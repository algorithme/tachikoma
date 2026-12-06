//! What a user sends in one turn: text and images in the caller's order.

use super::ImageInput;

/// One user turn. `&str` and `String` convert to a single text part.
#[derive(Clone, PartialEq)]
pub struct UserContent {
    pub parts: Vec<ContentPart>,
}

#[derive(Clone, PartialEq)]
pub enum ContentPart {
    Text(String),
    Image(ImageInput),
}

impl UserContent {
    /// True when there is neither non-blank text nor an image.
    pub fn is_empty(&self) -> bool {
        !self.parts.iter().any(|part| match part {
            ContentPart::Text(text) => !text.trim().is_empty(),
            ContentPart::Image(_) => true,
        })
    }

    pub fn images(&self) -> impl Iterator<Item = &ImageInput> {
        self.parts.iter().filter_map(|part| match part {
            ContentPart::Image(image) => Some(image),
            ContentPart::Text(_) => None,
        })
    }

    /// The text of content that is exactly one text part, which providers encode as a plain string.
    pub fn as_single_text(&self) -> Option<&str> {
        match self.parts.as_slice() {
            [ContentPart::Text(text)] => Some(text),
            _ => None,
        }
    }
}

impl From<Vec<ContentPart>> for UserContent {
    fn from(parts: Vec<ContentPart>) -> Self {
        Self { parts }
    }
}

impl From<String> for UserContent {
    fn from(text: String) -> Self {
        vec![ContentPart::Text(text)].into()
    }
}

impl From<&str> for UserContent {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl From<&String> for UserContent {
    fn from(text: &String) -> Self {
        text.as_str().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emptiness_requires_neither_visible_text_nor_an_image() {
        let image = ImageInput::from_bytes(b"\x89PNG\r\n\x1a\nrest".to_vec()).unwrap();
        assert!(UserContent::from(" \n ").is_empty());
        assert!(UserContent::from(vec![]).is_empty());
        assert!(!UserContent::from(vec![ContentPart::Image(image.clone())]).is_empty());
        let mixed = UserContent::from(vec![
            ContentPart::Image(image),
            ContentPart::Text("Describe".into()),
        ]);
        assert!(!mixed.is_empty());
        assert_eq!(mixed.images().count(), 1);
        assert_eq!(mixed.as_single_text(), None);
        assert_eq!(UserContent::from("Hi").as_single_text(), Some("Hi"));
    }
}
