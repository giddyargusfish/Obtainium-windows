//! App-list labels are local display metadata; they never identify an installer
//! or change the repository key, an installed-app link, or a check result.
use serde::{Deserialize, Serialize};

const MAX_CATEGORIES: usize = 10;
const MAX_CATEGORY: usize = 64;
const MAX_LABEL: usize = 100;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppLabels {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
}

fn label(value: &str, limit: usize) -> bool {
    value == value.trim()
        && value.encode_utf16().count() <= limit
        && !value.chars().any(|c| {
            c.is_control() || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

pub fn valid_name(value: &str) -> bool {
    label(value, MAX_LABEL)
}

fn valid_category(value: &str) -> bool {
    !value.is_empty() && label(value, MAX_CATEGORY)
}

impl AppLabels {
    pub fn is_empty(&self) -> bool {
        self.name.is_empty() && self.author.is_empty() && self.categories.is_empty()
    }

    pub fn valid(&self) -> bool {
        valid_name(&self.name)
            && valid_name(&self.author)
            && self.categories.len() <= MAX_CATEGORIES
            && self.categories.iter().enumerate().all(|(i, category)| {
                valid_category(category)
                    && self.categories[..i]
                        .iter()
                        .all(|prior| prior.to_lowercase() != category.to_lowercase())
            })
    }

    pub(crate) fn import(
        name: &str,
        author: &str,
        categories: impl IntoIterator<Item = String>,
    ) -> (Self, bool) {
        let name = name.trim();
        let author = author.trim();
        let mut changed = !valid_name(name) || !valid_name(author);
        let mut result = Self {
            name: if valid_name(name) {
                name.to_owned()
            } else {
                String::new()
            },
            author: if valid_name(author) {
                author.to_owned()
            } else {
                String::new()
            },
            categories: Vec::new(),
        };
        for candidate in categories {
            let trimmed = candidate.trim();
            if !valid_category(trimmed) || result.categories.len() == MAX_CATEGORIES {
                changed = true;
            } else if result
                .categories
                .iter()
                .all(|prior| prior.to_lowercase() != trimmed.to_lowercase())
            {
                result.categories.push(trimmed.into());
            }
        }
        (result, changed)
    }

    pub fn search_matches(&self, key: &str, terms: &[String]) -> bool {
        let text = std::iter::once(key)
            .chain([self.name.as_str(), self.author.as_str()])
            .chain(self.categories.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        terms.iter().all(|term| text.contains(term))
    }
}

pub fn terms(value: &str) -> Vec<String> {
    value.split_whitespace().map(str::to_lowercase).collect()
}

pub fn format_categories(categories: &[String]) -> String {
    categories
        .iter()
        .map(|s| {
            if s.contains([',', '"']) {
                format!("\"{}\"", s.replace('"', "\"\""))
            } else {
                s.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn parse_categories(text: &str) -> Result<Vec<String>, &'static str> {
    const MSG: &str = "Use up to 10 different categories of 64 characters each. Use commas between names, and quotes around a name containing a comma.";
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut fields = Vec::new();
    let mut rest = text.trim();
    loop {
        let (field, tail) = if let Some(quoted) = rest.strip_prefix('"') {
            let mut value = String::new();
            let mut chars = quoted.char_indices().peekable();
            let mut close = None;
            while let Some((i, c)) = chars.next() {
                if c != '"' {
                    value.push(c);
                } else if chars.peek().is_some_and(|(_, x)| *x == '"') {
                    chars.next();
                    value.push('"');
                } else {
                    close = Some(i);
                    break;
                }
            }
            (
                value,
                quoted.get(close.ok_or(MSG)? + 1..).ok_or(MSG)?.trim_start(),
            )
        } else {
            let (unquoted, tail) = rest.split_at(rest.find(',').unwrap_or(rest.len()));
            if unquoted.contains('"') {
                return Err(MSG);
            }
            (unquoted.trim().to_owned(), tail)
        };
        if !valid_category(&field)
            || fields.len() == MAX_CATEGORIES
            || fields
                .iter()
                .any(|prior: &String| prior.to_lowercase() == field.to_lowercase())
        {
            return Err(MSG);
        }
        fields.push(field);
        if tail.is_empty() {
            return Ok(fields);
        }
        rest = tail.strip_prefix(',').ok_or(MSG)?.trim_start();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_editor_roundtrips_comma_unicode_and_quote() {
        let sample = vec![
            "Graphics, Audio".into(),
            "Say \"Hello\"".into(),
            "写真 編集".into(),
        ];
        assert_eq!(
            parse_categories(&format_categories(&sample)).unwrap(),
            sample
        );
        assert_eq!(parse_categories("  ").unwrap(), Vec::<String>::new());
        for invalid in [
            "Video, video",
            "Tools,",
            "\"Missing",
            "\"Good\" text",
            "x\u{202e}y",
        ] {
            assert!(parse_categories(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn search_combines_source_identity_label_author_and_category() {
        let labels = AppLabels {
            name: "Art Studio".into(),
            author: "Example artists".into(),
            categories: vec!["Image Editing".into()],
        };
        assert!(labels.search_matches(
            "github.com/owner/illustrator",
            &terms("STUDIO owner image EXAMPLE")
        ));
        assert!(!labels.search_matches("github.com/owner/illustrator", &terms("studio other")));
    }
}
