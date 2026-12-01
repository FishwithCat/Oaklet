#[derive(Clone, Debug)]
pub struct Node {
    pub tag: String,
}

impl Node {
    pub fn new(tag: &str) -> Self {
        Self {
            tag: tag.to_string(),
        }
    }

    pub fn tag(&self) -> &str {
        &self.tag
    }
}
