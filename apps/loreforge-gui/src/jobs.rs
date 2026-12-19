//! Background jobs and the jobs panel: long tasks (adding books, and later converting,
//! downloading and syncing) run on their own threads, report progress, can be stopped, and
//! hand their result back to the window when done.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{self, ProgressBar, Ui};

/// Identifies one job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JobId(u64);

/// A finished job's result: a line for the jobs panel and the value the window acts on.
#[derive(Debug)]
pub struct Done<T> {
    /// What the job did, e.g. "Added 3 books".
    pub summary: String,
    /// The result handed back to the window.
    pub output: T,
}

/// Where a job stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobState {
    /// Still working.
    Running,
    /// Finished, with what it did.
    Finished(String),
    /// Stopped on request before finishing, with what it did until then.
    Stopped(String),
    /// Failed, with why.
    Failed(String),
}

/// What a job's work and the panel share: progress and the request to stop.
#[derive(Debug, Default)]
struct Shared {
    done: AtomicUsize,
    total: AtomicUsize,
    stop: AtomicBool,
}

/// Handed to a job's work, to report progress and check whether to stop.
#[derive(Debug, Clone)]
pub struct JobContext {
    shared: Arc<Shared>,
    ctx: egui::Context,
}

impl JobContext {
    /// Say how many steps the job has.
    pub fn set_total(&self, total: usize) {
        // `Relaxed` is enough: the numbers are only shown, and nothing else depends on them.
        self.shared.total.store(total, Ordering::Relaxed);
        self.ctx.request_repaint();
    }

    /// Count one step as done.
    pub fn advance(&self) {
        self.shared.done.fetch_add(1, Ordering::Relaxed);
        self.ctx.request_repaint();
    }

    /// Whether the job was asked to stop; work checks this between steps.
    #[must_use]
    pub fn should_stop(&self) -> bool {
        self.shared.stop.load(Ordering::Relaxed)
    }
}

/// One job as the panel lists it.
#[derive(Debug)]
struct Job {
    id: JobId,
    name: String,
    started: Instant,
    /// How long it took, once it has finished.
    took: Option<Duration>,
    state: JobState,
    shared: Arc<Shared>,
}

/// What a job's thread sends back: its id and its work's result.
type Outcome<T> = (JobId, Result<Done<T>, String>);

/// Every job of the window, running or finished. `T` is what jobs hand back.
#[derive(Debug)]
pub struct Jobs<T> {
    list: Vec<Job>,
    next_id: u64,
    sender: Sender<Outcome<T>>,
    receiver: Receiver<Outcome<T>>,
    /// Whether the jobs panel is open.
    open: bool,
}

impl<T> Default for Jobs<T> {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            list: Vec::new(),
            next_id: 0,
            sender,
            receiver,
            open: false,
        }
    }
}

impl<T: Send + 'static> Jobs<T> {
    /// Start `work` on its own thread.
    ///
    /// # Arguments
    ///
    /// * `name` - What the panel calls the job, e.g. "Add 3 books".
    /// * `ctx` - The window's egui context, redrawn as the job progresses.
    /// * `work` - The task; it reports progress through its [`JobContext`] and returns what
    ///   it did, or why it failed.
    ///
    /// # Returns
    ///
    /// The job's id.
    pub fn spawn(
        &mut self,
        name: String,
        ctx: &egui::Context,
        work: impl FnOnce(&JobContext) -> Result<Done<T>, String> + Send + 'static,
    ) -> JobId {
        let id = JobId(self.next_id);
        self.next_id += 1;
        let shared = Arc::new(Shared::default());
        let context = JobContext {
            shared: Arc::clone(&shared),
            ctx: ctx.clone(),
        };
        let sender = self.sender.clone();
        let spawned = thread::Builder::new()
            .name(format!("job-{}", id.0))
            .spawn(move || {
                let outcome = work(&context);
                // The window may be closing; then nobody waits for the result.
                let _ = sender.send((id, outcome));
                context.ctx.request_repaint();
            });
        let state = match spawned {
            Ok(_) => JobState::Running,
            Err(error) => JobState::Failed(format!("could not start: {error}")),
        };
        tracing::info!(job = id.0, %name, "job started");
        self.list.push(Job {
            id,
            name,
            started: Instant::now(),
            took: None,
            state,
            shared,
        });
        id
    }

    /// Collect the jobs that finished since the last call.
    ///
    /// # Returns
    ///
    /// The outputs of the jobs that finished (stopped jobs included, with what they did until
    /// they stopped), for the window to act on.
    pub fn poll(&mut self) -> Vec<(JobId, T)> {
        let mut outputs = Vec::new();
        for (id, outcome) in self.receiver.try_iter() {
            let Some(job) = self.list.iter_mut().find(|job| job.id == id) else {
                continue;
            };
            job.took = Some(job.started.elapsed());
            job.state = match outcome {
                Ok(done) => {
                    outputs.push((id, done.output));
                    if job.shared.stop.load(Ordering::Relaxed) {
                        JobState::Stopped(done.summary)
                    } else {
                        JobState::Finished(done.summary)
                    }
                }
                Err(message) => JobState::Failed(message),
            };
            tracing::info!(job = id.0, state = ?job.state, "job ended");
        }
        outputs
    }

    /// How many jobs are still running.
    #[must_use]
    pub fn running(&self) -> usize {
        self.list
            .iter()
            .filter(|job| job.state == JobState::Running)
            .count()
    }

    /// Open or close the jobs panel.
    pub fn toggle_panel(&mut self) {
        self.open = !self.open;
    }

    /// Draw the jobs panel as a window over the main one, if it is open.
    ///
    /// # Arguments
    ///
    /// * `ctx` - The window's egui context.
    pub fn show_panel(&mut self, ctx: &egui::Context) {
        let mut open = self.open;
        egui::Window::new("Jobs")
            .open(&mut open)
            .default_width(420.0)
            .show(ctx, |ui| self.list(ui));
        self.open = open;
    }

    /// The list of jobs, newest first, with a button to clear the finished ones.
    fn list(&mut self, ui: &mut Ui) {
        if self.list.is_empty() {
            ui.label("No jobs yet.");
            return;
        }
        if ui.button("Clear finished").clicked() {
            self.list.retain(|job| job.state == JobState::Running);
        }
        ui.separator();
        // `.rev()` walks the list from the end, so the newest job comes first.
        for job in self.list.iter().rev() {
            ui.horizontal(|ui| {
                ui.strong(&job.name);
                ui.weak(elapsed(job.took.unwrap_or_else(|| job.started.elapsed())));
            });
            match &job.state {
                JobState::Running => {
                    let (done, total) = (
                        job.shared.done.load(Ordering::Relaxed),
                        job.shared.total.load(Ordering::Relaxed),
                    );
                    ui.horizontal(|ui| {
                        ui.add(
                            ProgressBar::new(fraction(done, total))
                                .text(format!("{done} of {total}"))
                                .desired_width(300.0),
                        );
                        let stopping = job.shared.stop.load(Ordering::Relaxed);
                        if ui
                            .add_enabled(!stopping, egui::Button::new("Stop"))
                            .clicked()
                        {
                            job.shared.stop.store(true, Ordering::Relaxed);
                        }
                    });
                    // Redraw while running, so the time and progress stay current.
                    ui.ctx().request_repaint_after(Duration::from_millis(250));
                }
                JobState::Finished(summary) => {
                    ui.label(summary);
                }
                JobState::Stopped(summary) => {
                    ui.label(format!("Stopped. {summary}"));
                }
                JobState::Failed(message) => {
                    ui.colored_label(ui.visuals().error_fg_color, message);
                }
            }
            ui.separator();
        }
    }
}

/// `done` out of `total` as a fraction for a progress bar; 0 while the total is unknown.
fn fraction(done: usize, total: usize) -> f32 {
    if total == 0 {
        return 0.0;
    }
    // Precision loss only beyond 16 million steps, invisible on a progress bar.
    #[allow(clippy::cast_precision_loss)]
    let fraction = done.min(total) as f32 / total as f32;
    fraction
}

/// A duration as minutes and seconds, e.g. "1:05".
fn elapsed(duration: Duration) -> String {
    let seconds = duration.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    /// Poll `jobs` until none is running, for at most ten seconds.
    fn finish<T: Send + 'static>(jobs: &mut Jobs<T>) -> Vec<(JobId, T)> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut outputs = Vec::new();
        while jobs.running() > 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
            outputs.extend(jobs.poll());
        }
        outputs
    }

    #[test]
    fn a_job_reports_progress_and_hands_back_its_output() {
        let ctx = egui::Context::default();
        let mut jobs = Jobs::default();

        let id = jobs.spawn("Count".to_owned(), &ctx, |job| {
            job.set_total(3);
            (0..3).for_each(|_| job.advance());
            Ok(Done {
                summary: "Counted 3".to_owned(),
                output: 42,
            })
        });
        let outputs = finish(&mut jobs);

        assert_eq!(outputs, [(id, 42)]);
        assert_eq!(
            jobs.list[0].state,
            JobState::Finished("Counted 3".to_owned())
        );
        assert_eq!(jobs.list[0].shared.done.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn a_failed_job_keeps_its_reason_and_hands_back_nothing() {
        let ctx = egui::Context::default();
        let mut jobs: Jobs<()> = Jobs::default();

        jobs.spawn("Fail".to_owned(), &ctx, |_| Err("disk full".to_owned()));

        assert_eq!(finish(&mut jobs).len(), 0);
        assert_eq!(jobs.list[0].state, JobState::Failed("disk full".to_owned()));
    }

    #[test]
    fn a_job_asked_to_stop_stops_between_steps() {
        let ctx = egui::Context::default();
        let mut jobs = Jobs::default();
        jobs.spawn("Wait".to_owned(), &ctx, |job| {
            let mut steps = 0;
            while !job.should_stop() {
                thread::sleep(Duration::from_millis(1));
                steps += 1;
            }
            Ok(Done {
                summary: format!("{steps} steps"),
                output: (),
            })
        });

        jobs.list[0].shared.stop.store(true, Ordering::Relaxed);
        finish(&mut jobs);

        assert!(matches!(jobs.list[0].state, JobState::Stopped(_)));
    }

    #[test]
    fn the_panel_lists_jobs_and_stops_a_running_one() {
        let ctx = egui::Context::default();
        let mut jobs: Jobs<()> = Jobs::default();
        jobs.spawn("Endless".to_owned(), &ctx, |job| {
            job.set_total(10);
            while !job.should_stop() {
                thread::sleep(Duration::from_millis(1));
            }
            Ok(Done {
                summary: "Nothing".to_owned(),
                output: (),
            })
        });
        jobs.toggle_panel();
        let mut harness =
            Harness::new_ui_state(|ui, jobs: &mut Jobs<()>| jobs.show_panel(ui.ctx()), jobs);
        harness.step();

        harness.get_by_label("Endless");
        harness.get_by_label("Stop").click();
        harness.step();
        finish(harness.state_mut());
        harness.step();

        harness.get_by_label("Stopped. Nothing");
    }

    #[test]
    fn times_and_fractions_read_naturally() {
        assert_eq!(elapsed(Duration::from_secs(65)), "1:05");
        assert!((fraction(1, 4) - 0.25).abs() < f32::EPSILON);
        assert!(fraction(3, 0).abs() < f32::EPSILON);
    }
}
