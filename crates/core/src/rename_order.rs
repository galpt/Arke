//! Names for files renamed by their place in a list: a prefix and a suffix in which every `*`
//! becomes the number of the file, as "Rename by order" makes them (`s1_e2_*` gives `s1_e2_1.png`,
//! `s1_e2_2.png`, and so on).
//!
//! Only the names are worked out here; nothing is renamed and no file is looked at.

use std::collections::HashSet;

use crate::path::{NameError, validate_file_name};

/// What stands for the number in a prefix or a suffix.
pub const COUNTER: char = '*';
/// Numbers are padded with zeros to at most this many digits.
pub const DIGITS_MAX: usize = 9;

/// One piece of a pattern. Text and counters write themselves differently, so a pattern need not
/// tell them apart.
trait NamePart {
    /// Adds this piece to `name`, for the file with this `number`.
    fn write(&self, number: &str, name: &mut String);
}

/// Text that is the same in every name.
struct Literal(String);

impl NamePart for Literal {
    fn write(&self, _: &str, name: &mut String) {
        name.push_str(&self.0);
    }
}

/// Where the number goes.
struct Counter;

impl NamePart for Counter {
    fn write(&self, number: &str, name: &mut String) {
        name.push_str(number);
    }
}

/// Names files by their position.
pub struct Pattern {
    parts: Vec<Box<dyn NamePart>>,
    start: u32,
    digits: usize,
}

impl Pattern {
    /// The pattern of `prefix` and `suffix`, whose first file has the number `start`, written with
    /// at least `digits` digits. Without a counter in either, the number goes between the two, as
    /// the names would all be the same otherwise. `None` while both are empty.
    pub fn new(prefix: &str, suffix: &str, start: u32, digits: usize) -> Option<Self> {
        if prefix.is_empty() && suffix.is_empty() {
            return None;
        }
        let mut parts = parse(prefix);
        if !prefix.contains(COUNTER) && !suffix.contains(COUNTER) {
            parts.push(Box::new(Counter));
        }
        parts.extend(parse(suffix));
        Some(Self {
            parts,
            start,
            digits: digits.clamp(1, DIGITS_MAX),
        })
    }

    /// The name of the file at `position` (from 0). `extension` comes with its period, or is empty.
    pub fn name(&self, position: usize, extension: &str) -> Result<String, NameError> {
        let number = u64::from(self.start) + position as u64;
        let number = format!("{number:0width$}", width = self.digits);
        let mut name = String::new();
        for part in &self.parts {
            part.write(&number, &mut name);
        }
        name.push_str(extension);
        validate_file_name(&name)?;
        Ok(name)
    }
}

/// `text` cut at its counters.
fn parse(text: &str) -> Vec<Box<dyn NamePart>> {
    let mut parts: Vec<Box<dyn NamePart>> = Vec::new();
    for (ix, piece) in text.split(COUNTER).enumerate() {
        if ix > 0 {
            parts.push(Box::new(Counter));
        }
        if !piece.is_empty() {
            parts.push(Box::new(Literal(piece.to_owned())));
        }
    }
    parts
}

/// Why files cannot be renamed as asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    /// A name that is not valid.
    Name(NameError),
    /// A name that a file not being renamed has.
    Taken(String),
}

impl From<NameError> for PlanError {
    fn from(error: NameError) -> Self {
        Self::Name(error)
    }
}

/// The new names of `files`, in their order; each keeps its extension. `others` are the names in
/// the folder that stay: none of them is given away. Letter case is ignored, as some folders do.
pub fn plan<'a>(
    files: &[&str],
    pattern: &Pattern,
    others: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<String>, PlanError> {
    let mut taken: HashSet<String> = others.into_iter().map(str::to_lowercase).collect();
    files
        .iter()
        .enumerate()
        .map(|(position, file)| {
            let name = pattern.name(position, extension(file))?;
            if taken.insert(name.to_lowercase()) {
                Ok(name)
            } else {
                Err(PlanError::Taken(name))
            }
        })
        .collect()
}

/// The prefix the names of `files` already have when they are one text and a number ("s" of
/// "s1.png" and "s2.jpg"); `None` when they are not all so.
pub fn common_prefix<'a>(files: &[&'a str]) -> Option<&'a str> {
    let prefix = |name: &'a str| {
        let stem = &name[..name.len() - extension(name).len()];
        let text = stem.trim_end_matches(|c: char| c.is_ascii_digit());
        (text.len() < stem.len()).then_some(text)
    };
    let first = prefix(files.first()?)?;
    files
        .iter()
        .all(|name| prefix(name) == Some(first))
        .then_some(first)
}

/// The extension of `name` with its period; empty without one.
fn extension(name: &str) -> &str {
    match name.rfind('.') {
        Some(at) if at > 0 => &name[at..],
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(prefix: &str, suffix: &str, start: u32, digits: usize, files: &[&str]) -> Vec<String> {
        let pattern = Pattern::new(prefix, suffix, start, digits).unwrap();
        plan(files, &pattern, []).unwrap()
    }

    #[test]
    fn every_counter_becomes_the_position() {
        let files = ["b.png", "a.jpg", "clip.tar.gz"];
        assert_eq!(names("s*", "", 1, 1, &files), ["s1.png", "s2.jpg", "s3.gz"]);
        assert_eq!(
            names("s*_e*_*", "", 1, 1, &files),
            ["s1_e1_1.png", "s2_e2_2.jpg", "s3_e3_3.gz"]
        );
        assert_eq!(names("s1_e2_*", "", 9, 1, &files)[1], "s1_e2_10.jpg");
    }

    #[test]
    fn a_pattern_without_a_counter_numbers_between_its_two_halves() {
        assert_eq!(
            names("shot", "_final", 0, 3, &["a.png", "README"]),
            ["shot000_final.png", "shot001_final"]
        );
        assert_eq!(names("", "-*", 1, 1, &["a.png"]), ["-1.png"]);
        assert!(Pattern::new("", "", 1, 1).is_none());
    }

    #[test]
    fn names_that_no_file_can_have_are_refused() {
        for prefix in ["a/b", "a:b", "what?"] {
            let pattern = Pattern::new(prefix, "", 1, 1).unwrap();
            assert_eq!(pattern.name(0, ".png"), Err(NameError::BadChars));
        }
        let pattern = Pattern::new("*", ".", 1, 1).unwrap();
        assert_eq!(pattern.name(0, ""), Err(NameError::Trailing));
    }

    #[test]
    fn a_name_of_a_file_that_stays_is_not_given_away() {
        let pattern = Pattern::new("s*", "", 1, 1).unwrap();
        assert_eq!(
            plan(&["a.png", "b.png"], &pattern, ["S2.PNG"]),
            Err(PlanError::Taken("s2.png".into()))
        );
        // The names of the files renamed are free: they get new ones too.
        assert!(plan(&["s2.png", "s1.png"], &pattern, ["notes.txt"]).is_ok());
    }

    #[test]
    fn names_that_are_one_text_and_a_number_have_a_prefix() {
        assert_eq!(common_prefix(&["s1.png", "s12.jpg"]), Some("s"));
        assert_eq!(common_prefix(&["1.png", "2.png"]), Some(""));
        assert_eq!(common_prefix(&["s1.png", "t2.png"]), None);
        assert_eq!(common_prefix(&["cat.png"]), None);
        assert_eq!(common_prefix(&[]), None);
    }

    #[test]
    fn hidden_files_have_no_extension() {
        assert_eq!(extension(".gitignore"), "");
        assert_eq!(extension("a.b.png"), ".png");
        assert_eq!(extension("README"), "");
    }
}
