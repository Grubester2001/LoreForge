//! Parsing Calibre's search language into an expression tree.
//!
//! Grammar, loosest-binding first:
//!
//! ```text
//! or_expr  := and_expr ("or" and_expr)*
//! and_expr := not_expr (["and"] not_expr)*      adjacent terms are joined by "and"
//! not_expr := "not" not_expr | atom
//! atom     := "(" or_expr ")" | term
//! term     := [field ":"] value                 field is a known name or "#label"
//!           | "search:" name | "vl:" name | "@" category ":" value
//! ```
//!
//! Saved searches and virtual libraries are parsed in place of the term that names them, so the
//! resulting tree holds no references to the library.
//!
//! The keywords ignore case. A value may contain quoted parts (`title:"dune messiah"`), in which
//! `\"` and `\\` are escapes; an unclosed quote is kept as a literal character, as Calibre does.

use std::collections::HashSet;

use regex::Regex;

use super::fields::Field;
use super::text::{equals_ignoring_case, fold, lowercase};
use super::{SearchDefinitions, SearchError};
use crate::library::model::CategoryItem;

/// A parsed search expression.
#[derive(Debug, Clone)]
pub(super) enum Expr {
    /// Every operand matches.
    And(Vec<Expr>),
    /// At least one operand matches.
    Or(Vec<Expr>),
    /// The operand does not match.
    Not(Box<Expr>),
    /// One field test.
    Term(Term),
}

/// A test of one field, or of every text field when `field` is [`Field::All`].
#[derive(Debug, Clone)]
pub(super) struct Term {
    pub(super) field: Field,
    pub(super) predicate: Predicate,
}

/// How a value is compared; which forms apply depends on the field's kind.
#[derive(Debug, Clone)]
pub(super) struct Predicate {
    /// The value as written, without quotes.
    pub(super) raw: String,
    /// The text test it implies.
    pub(super) text: TextTest,
    /// A comparison operator and the value after it, for numbers and dates.
    pub(super) comparison: Option<(Comparison, String)>,
    /// For `identifiers:type:value`, the separate tests of the type and the value. (Boxed, as
    /// it is rare: other predicates then carry only a null pointer.)
    pub(super) identifier: Option<Box<IdentifierTest>>,
}

/// How `identifiers:` tests a `type:value` search, as Calibre does: a leading `=` or `~` tests
/// the type (exactly, or by regular expression; by substring without one), and the value has
/// its own `=`, `~`, `true` or `false`, a substring by default, so an empty value matches any.
#[derive(Debug, Clone)]
pub(super) struct IdentifierTest {
    /// The test of the identifier's type, e.g. `isbn`.
    pub(super) scheme: TextTest,
    /// The test of its value.
    pub(super) value: TextTest,
}

/// How a text field is tested.
#[derive(Debug, Clone)]
pub(super) enum TextTest {
    /// Contains the value, ignoring case and accents; holds the value folded (see [`fold`]).
    Contains(String),
    /// Equals the value, ignoring case (`=value`); holds the value in lower case.
    Exact(String),
    /// Matches a case-insensitive regular expression (`~value`).
    Regex(Regex),
    /// Has a value (`true`) or has none (`false`).
    HasValue(bool),
    /// Equals one of the values, ignoring case; holds them in lower case (see [`lowercase`]).
    /// Built for the items of a user category, never parsed from text.
    OneOf(HashSet<String>),
}

/// A comparison operator for numbers and dates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Comparison {
    Equal,
    NotEqual,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

/// Parse a whole query, resolving the names it uses through `definitions`.
pub(super) fn parse(query: &str, definitions: &SearchDefinitions) -> Result<Expr, SearchError> {
    Resolver {
        definitions,
        expanding: Vec::new(),
    }
    .parse(query)
}

/// An expression no book matches.
const fn nothing() -> Expr {
    Expr::Or(Vec::new())
}

/// Turns `search:`, `vl:` and `@category:` terms into the expressions they stand for.
struct Resolver<'defs> {
    definitions: &'defs SearchDefinitions,
    /// The saved searches (`"search"`) and virtual libraries (`"vl"`) being expanded, innermost
    /// last, to catch one that refers back to itself.
    expanding: Vec<(&'static str, &'defs str)>,
}

impl<'defs> Resolver<'defs> {
    /// Parse one query text: the user's, or that of a saved search or virtual library.
    fn parse(&mut self, query: &str) -> Result<Expr, SearchError> {
        let tokens = tokenize(query);
        if tokens.is_empty() {
            return Ok(Expr::And(Vec::new()));
        }
        let mut parser = Parser {
            tokens,
            position: 0,
            resolver: self,
        };
        let expr = parser.or_expr()?;
        if parser.position < parser.tokens.len() {
            return Err(SearchError::Syntax("unexpected closing parenthesis"));
        }
        Ok(expr)
    }

    /// `search:name`: the name ignores case and may start with `=`.
    fn saved_search(&mut self, value: &str) -> Result<Expr, SearchError> {
        let wanted = lowercase(value.strip_prefix('=').unwrap_or(value));
        let definitions = self.definitions;
        let (name, query) = definitions
            .saved_searches
            .iter()
            .find(|(name, _)| equals_ignoring_case(name, &wanted))
            .ok_or_else(|| SearchError::UnknownSavedSearch(value.to_owned()))?;
        self.expand("search", name, query)
    }

    /// `vl:name`: the name must match exactly; an empty name matches nothing.
    fn virtual_library(&mut self, value: &str) -> Result<Expr, SearchError> {
        if value.is_empty() {
            return Ok(nothing());
        }
        let definitions = self.definitions;
        let (name, query) = definitions
            .virtual_libraries
            .get_key_value(value)
            .ok_or_else(|| SearchError::UnknownVirtualLibrary(value.to_owned()))?;
        self.expand("vl", name, query)
    }

    /// Parse a saved search or virtual library, refusing one already being expanded.
    fn expand(
        &mut self,
        kind: &'static str,
        name: &'defs str,
        query: &str,
    ) -> Result<Expr, SearchError> {
        if self.expanding.contains(&(kind, name)) {
            return Err(SearchError::Recursive(name.to_owned()));
        }
        self.expanding.push((kind, name));
        let expr = self.parse(query);
        self.expanding.pop();
        expr
    }

    /// `@category:value`: books with any of the category's items, or with none of them when
    /// the value is exactly `false`. An unknown category or a value shorter than two characters
    /// matches nothing, as in Calibre.
    fn user_category(&self, category: &str, value: &str) -> Expr {
        let wanted = lowercase(category);
        let Some(category) = self
            .definitions
            .user_categories
            .iter()
            .find(|candidate| equals_ignoring_case(&candidate.name, &wanted))
        else {
            return nothing();
        };
        if value.chars().nth(1).is_none() {
            return nothing();
        }
        let any = any_item(&category.items);
        if value == "false" {
            Expr::Not(Box::new(any))
        } else {
            any
        }
    }
}

/// Matches books that have at least one of `items`, each compared like `field:"=value"`. Items of
/// text-list fields are grouped into one set lookup per field, so a large category costs one
/// hash lookup per value of the book instead of one comparison per item.
fn any_item(items: &[CategoryItem]) -> Expr {
    let mut sets: Vec<(Field, HashSet<String>)> = Vec::new();
    let mut singles = Vec::new();
    for item in items {
        let Some(field) = Field::from_name(&item.field) else {
            continue;
        };
        if field.compares_as_text() {
            let value = lowercase(&item.value).into_owned();
            match sets.iter_mut().find(|(known, _)| *known == field) {
                Some((_, set)) => {
                    set.insert(value);
                }
                None => sets.push((field, HashSet::from([value]))),
            }
        } else {
            let mut predicate = exact(&item.value);
            if field == Field::Identifiers {
                // An item whose value part is an invalid regular expression simply compares
                // whole values.
                predicate.identifier = identifier_test(&predicate.raw).ok().flatten();
            }
            singles.push(Expr::Term(Term { field, predicate }));
        }
    }
    let mut operands: Vec<Expr> = sets
        .into_iter()
        .map(|(field, set)| {
            Expr::Term(Term {
                field,
                predicate: Predicate {
                    raw: String::new(),
                    text: TextTest::OneOf(set),
                    comparison: None,
                    identifier: None,
                },
            })
        })
        .collect();
    operands.extend(singles);
    flatten(operands, Expr::Or)
}

/// The predicate of `field:"=value"`, built without re-parsing `value`.
fn exact(value: &str) -> Predicate {
    Predicate {
        raw: format!("={value}"),
        text: TextTest::Exact(lowercase(value).into_owned()),
        comparison: Some((Comparison::Equal, value.to_owned())),
        identifier: None,
    }
}

/// One lexical token.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Open,
    Close,
    /// A word with its quotes removed, and where its first unquoted `:` was, if any.
    Word {
        text: String,
        colon: Option<usize>,
        quoted: bool,
    },
}

/// Split a query into words and parentheses.
fn tokenize(query: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = query.char_indices().peekable();
    while let Some(&(_, character)) = chars.peek() {
        match character {
            _ if character.is_whitespace() => {
                chars.next();
            }
            '(' => {
                chars.next();
                tokens.push(Token::Open);
            }
            ')' => {
                chars.next();
                tokens.push(Token::Close);
            }
            _ => {
                let mut text = String::new();
                let mut colon = None;
                let mut quoted = false;
                while let Some(&(offset, character)) = chars.peek() {
                    if character.is_whitespace() || character == '(' || character == ')' {
                        break;
                    }
                    chars.next();
                    if character == '"' {
                        // Copy the quoted part if it is closed; otherwise the quote is literal.
                        let rest = &query[offset + 1..];
                        match closing_quote(rest) {
                            Some(length) => {
                                unescape_into(&rest[..length], &mut text);
                                quoted = true;
                                // Skip the quoted part and its closing quote.
                                let end = offset + 1 + length;
                                while chars.peek().is_some_and(|&(next, _)| next <= end) {
                                    chars.next();
                                }
                            }
                            None => text.push('"'),
                        }
                    } else {
                        if character == ':' && colon.is_none() {
                            colon = Some(text.len());
                        }
                        text.push(character);
                    }
                }
                tokens.push(Token::Word {
                    text,
                    colon,
                    quoted,
                });
            }
        }
    }
    tokens
}

/// Byte length of a quoted part up to (not including) its closing quote, skipping escapes.
fn closing_quote(rest: &str) -> Option<usize> {
    let mut escaped = false;
    for (offset, character) in rest.char_indices() {
        match character {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return Some(offset),
            _ => {}
        }
    }
    None
}

/// Append a quoted part with `\"` and `\\` unescaped.
fn unescape_into(quoted: &str, out: &mut String) {
    let mut chars = quoted.chars();
    while let Some(character) = chars.next() {
        if character == '\\' {
            match chars.next() {
                Some(escaped @ ('"' | '\\')) => out.push(escaped),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(character);
        }
    }
}

/// Recursive-descent parser over the tokens.
struct Parser<'res, 'defs> {
    tokens: Vec<Token>,
    position: usize,
    resolver: &'res mut Resolver<'defs>,
}

impl Parser<'_, '_> {
    fn peek_keyword(&self, keyword: &str) -> bool {
        matches!(
            self.tokens.get(self.position),
            Some(Token::Word { text, quoted: false, .. }) if text.eq_ignore_ascii_case(keyword)
        )
    }

    fn or_expr(&mut self) -> Result<Expr, SearchError> {
        let mut operands = vec![self.and_expr()?];
        while self.peek_keyword("or") {
            self.position += 1;
            operands.push(self.and_expr()?);
        }
        Ok(flatten(operands, Expr::Or))
    }

    fn and_expr(&mut self) -> Result<Expr, SearchError> {
        let mut operands = vec![self.not_expr()?];
        loop {
            if self.peek_keyword("and") {
                self.position += 1;
            } else if self.position >= self.tokens.len()
                || self.peek_keyword("or")
                || self.tokens[self.position] == Token::Close
            {
                break;
            }
            operands.push(self.not_expr()?);
        }
        Ok(flatten(operands, Expr::And))
    }

    fn not_expr(&mut self) -> Result<Expr, SearchError> {
        if self.peek_keyword("not") {
            self.position += 1;
            return Ok(Expr::Not(Box::new(self.not_expr()?)));
        }
        self.atom()
    }

    fn atom(&mut self) -> Result<Expr, SearchError> {
        let token = self
            .tokens
            .get(self.position)
            .cloned()
            .ok_or(SearchError::Syntax("expected a search term"))?;
        self.position += 1;
        match token {
            Token::Open => {
                let inner = self.or_expr()?;
                if self.tokens.get(self.position) != Some(&Token::Close) {
                    return Err(SearchError::Syntax("missing closing parenthesis"));
                }
                self.position += 1;
                Ok(inner)
            }
            Token::Close => Err(SearchError::Syntax("expected a search term")),
            Token::Word { text, colon, .. } => self.word(&text, colon),
        }
    }

    /// A word: a reference to a named search or category, or an ordinary term.
    fn word(&mut self, text: &str, colon: Option<usize>) -> Result<Expr, SearchError> {
        if let Some(colon) = colon {
            let (name, value) = (&text[..colon], &text[colon + 1..]);
            if name.eq_ignore_ascii_case("search") {
                return self.resolver.saved_search(value);
            }
            if name.eq_ignore_ascii_case("vl") {
                return self.resolver.virtual_library(value);
            }
            if let Some(category) = name.strip_prefix('@') {
                return Ok(self.resolver.user_category(category, value));
            }
        }
        term(text, colon).map(Expr::Term)
    }
}

/// A single operand stays as it is; several are combined with `combine`.
fn flatten(mut operands: Vec<Expr>, combine: fn(Vec<Expr>) -> Expr) -> Expr {
    if operands.len() == 1 {
        operands.remove(0)
    } else {
        combine(operands)
    }
}

/// Build a term from a word, splitting off a field name before its first unquoted colon. An
/// unknown name makes the whole word a value searched in every field, as in Calibre.
fn term(text: &str, colon: Option<usize>) -> Result<Term, SearchError> {
    if let Some(colon) = colon
        && let Some(field) = Field::from_name(&text[..colon])
    {
        let value = &text[colon + 1..];
        let mut predicate = predicate(value)?;
        if field == Field::Identifiers {
            predicate.identifier = identifier_test(value)?;
        }
        return Ok(Term { field, predicate });
    }
    Ok(Term {
        field: Field::All,
        predicate: predicate(text)?,
    })
}

/// Interpret a value: `true`/`false`, `=exact`, `~regex`, `\literal` or a plain substring, plus
/// a comparison operator for numeric and date fields.
fn predicate(value: &str) -> Result<Predicate, SearchError> {
    let text = if value.eq_ignore_ascii_case("true") {
        TextTest::HasValue(true)
    } else if value.eq_ignore_ascii_case("false") {
        TextTest::HasValue(false)
    } else if let Some(exact) = value.strip_prefix('=') {
        TextTest::Exact(exact.to_lowercase())
    } else if let Some(pattern) = value.strip_prefix('~') {
        TextTest::Regex(regex(pattern)?)
    } else {
        TextTest::Contains(fold(value.strip_prefix('\\').unwrap_or(value)).into_owned())
    };
    Ok(Predicate {
        raw: value.to_owned(),
        text,
        comparison: comparison(value),
        identifier: None,
    })
}

/// A case-insensitive regular expression.
fn regex(pattern: &str) -> Result<Regex, SearchError> {
    regex::RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .map_err(|error| SearchError::Regex(error.to_string()))
}

/// The type and value tests of an `identifiers:` search value (see [`IdentifierTest`]), or
/// `None` if it has no `type:` part.
fn identifier_test(value: &str) -> Result<Option<Box<IdentifierTest>>, SearchError> {
    let (mode, rest) = match value.as_bytes().first() {
        Some(&mode @ (b'=' | b'~')) => (Some(mode), &value[1..]),
        _ => (None, value),
    };
    let Some((scheme, wanted)) = rest.split_once(':') else {
        return Ok(None);
    };
    let scheme = match mode {
        Some(b'=') => TextTest::Exact(scheme.to_lowercase()),
        Some(_) => TextTest::Regex(regex(scheme)?),
        None => TextTest::Contains(fold(scheme).into_owned()),
    };
    // An empty value (`isbn:`) asks only for the type, where an empty substring elsewhere
    // matches nothing.
    let value = if wanted.is_empty() {
        TextTest::HasValue(true)
    } else {
        predicate(wanted)?.text
    };
    Ok(Some(Box::new(IdentifierTest { scheme, value })))
}

/// Split a leading comparison operator off a value (no operator means "equal").
fn comparison(value: &str) -> Option<(Comparison, String)> {
    let operators = [
        (">=", Comparison::GreaterOrEqual),
        ("<=", Comparison::LessOrEqual),
        ("!=", Comparison::NotEqual),
        (">", Comparison::Greater),
        ("<", Comparison::Less),
        ("=", Comparison::Equal),
    ];
    let (operator, rest) = operators
        .iter()
        .find_map(|(prefix, operator)| value.strip_prefix(prefix).map(|rest| (*operator, rest)))
        .unwrap_or((Comparison::Equal, value));
    (!rest.is_empty()).then(|| (operator, rest.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_plain(query: &str) -> Result<Expr, SearchError> {
        parse(query, &SearchDefinitions::default())
    }

    fn words(query: &str) -> Vec<String> {
        tokenize(query)
            .into_iter()
            .map(|token| match token {
                Token::Open => "(".to_owned(),
                Token::Close => ")".to_owned(),
                Token::Word { text, .. } => text,
            })
            .collect()
    }

    #[test]
    fn tokens_handle_quotes_escapes_and_parentheses() {
        assert_eq!(
            words(r#"(title:"dune messiah" or tags:"a \"b\"")"#),
            ["(", "title:dune messiah", "or", "tags:a \"b\"", ")"]
        );
        assert_eq!(
            words(r#"title:"Dune"#),
            [r#"title:"Dune"#],
            "unclosed quote is literal"
        );
        assert_eq!(words(r#""a:b""#), ["a:b"]);
    }

    #[test]
    fn quoted_colon_is_not_a_field_separator() {
        let tokens = tokenize(r#""title:dune""#);

        assert!(matches!(&tokens[0], Token::Word { colon: None, .. }));
    }

    #[test]
    fn precedence_is_not_then_and_then_or() -> Result<(), SearchError> {
        let expr = parse_plain("a b or not c and d")?;

        let Expr::Or(alternatives) = expr else {
            panic!("top level is or: {expr:?}");
        };
        assert!(matches!(&alternatives[0], Expr::And(both) if both.len() == 2));
        assert!(matches!(&alternatives[1], Expr::And(both) if matches!(both[0], Expr::Not(_))));
        Ok(())
    }

    #[test]
    fn syntax_errors_are_reported() {
        for query in ["humor or", "(dune", "dune)", "not", "title:~("] {
            assert!(parse_plain(query).is_err(), "{query}");
        }
    }

    #[test]
    fn unknown_field_is_searched_as_a_word() -> Result<(), SearchError> {
        let Expr::Term(term) = parse_plain("nosuchfield:x")? else {
            panic!("single term");
        };

        assert_eq!(term.field, Field::All);
        assert_eq!(term.predicate.raw, "nosuchfield:x");
        Ok(())
    }

    #[test]
    fn values_pick_their_test() -> Result<(), SearchError> {
        let text_test = |query: &str| -> Result<TextTest, SearchError> {
            match parse_plain(query)? {
                Expr::Term(term) => Ok(term.predicate.text),
                other => panic!("single term: {other:?}"),
            }
        };

        assert!(matches!(text_test("tags:true")?, TextTest::HasValue(true)));
        assert!(matches!(
            text_test("tags:FALSE")?,
            TextTest::HasValue(false)
        ));
        assert!(matches!(text_test("title:=Dune")?, TextTest::Exact(text) if text == "dune"));
        assert!(matches!(
            text_test(r#"title:"=dune messiah""#)?,
            TextTest::Exact(_)
        ));
        assert!(matches!(text_test("title:~^d")?, TextTest::Regex(_)));
        assert!(matches!(text_test(r"tags:\=sf")?, TextTest::Contains(text) if text == "=sf"));
        Ok(())
    }

    #[test]
    fn comparisons_split_their_operator() {
        assert_eq!(
            comparison(">=4"),
            Some((Comparison::GreaterOrEqual, "4".to_owned()))
        );
        assert_eq!(comparison("<1k"), Some((Comparison::Less, "1k".to_owned())));
        assert_eq!(comparison("5"), Some((Comparison::Equal, "5".to_owned())));
        assert_eq!(comparison(">"), None);
    }
}
