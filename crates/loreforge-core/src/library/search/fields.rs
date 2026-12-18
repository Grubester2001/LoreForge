//! The fields a search can name, with Calibre's names for them.

/// A searchable field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Field {
    /// Every text field (an unprefixed term).
    All,
    Title,
    TitleSort,
    Authors,
    AuthorSort,
    Tags,
    Series,
    Publisher,
    Comments,
    Uuid,
    Languages,
    Formats,
    Identifiers,
    /// The `isbn` identifier.
    Isbn,
    /// The rating in stars.
    Rating,
    SeriesIndex,
    Id,
    /// Size in bytes of the book's largest file.
    Size,
    Pubdate,
    /// When the book was added.
    Added,
    LastModified,
    Cover,
    /// A custom column, by label in lower case.
    Custom(String),
}

impl Field {
    /// The field Calibre calls `name` (ignoring case), or `None` if there is none. Custom columns
    /// are named `#label`.
    pub(super) fn from_name(name: &str) -> Option<Self> {
        if let Some(label) = name.strip_prefix('#') {
            return (!label.is_empty()).then(|| Self::Custom(label.to_lowercase()));
        }
        Some(match name.to_ascii_lowercase().as_str() {
            "title" => Self::Title,
            "title_sort" | "sort" => Self::TitleSort,
            "author" | "authors" => Self::Authors,
            "author_sort" => Self::AuthorSort,
            "tag" | "tags" => Self::Tags,
            "series" => Self::Series,
            "publisher" => Self::Publisher,
            "comment" | "comments" => Self::Comments,
            "uuid" => Self::Uuid,
            "language" | "languages" => Self::Languages,
            "format" | "formats" => Self::Formats,
            "identifier" | "identifiers" => Self::Identifiers,
            "isbn" => Self::Isbn,
            "rating" => Self::Rating,
            "series_index" => Self::SeriesIndex,
            "id" => Self::Id,
            "size" => Self::Size,
            "pubdate" => Self::Pubdate,
            "date" | "timestamp" => Self::Added,
            "last_modified" => Self::LastModified,
            "cover" => Self::Cover,
            _ => return None,
        })
    }

    /// Whether `field:"=value"` is a plain case-insensitive comparison with each of the field's
    /// text values, so several such tests can be answered by one set lookup.
    pub(super) const fn compares_as_text(&self) -> bool {
        matches!(
            self,
            Self::Authors
                | Self::Tags
                | Self::Series
                | Self::Publisher
                | Self::Formats
                | Self::Languages
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_ignore_case_and_accept_synonyms() {
        assert_eq!(Field::from_name("TITLE"), Some(Field::Title));
        assert_eq!(Field::from_name("author"), Some(Field::Authors));
        assert_eq!(Field::from_name("date"), Some(Field::Added));
        assert_eq!(
            Field::from_name("#Read"),
            Some(Field::Custom("read".to_owned()))
        );
        assert_eq!(Field::from_name("#"), None);
        assert_eq!(Field::from_name("nosuchfield"), None);
    }
}
