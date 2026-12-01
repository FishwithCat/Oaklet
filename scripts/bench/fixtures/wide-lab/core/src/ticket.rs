#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub id: u32,
    pub title: String,
}

impl Ticket {
    pub fn new(id: u32, title: &str) -> Self {
        Self {
            id,
            title: title.to_string(),
        }
    }

    pub fn label(&self) -> String {
        format!("#{} {}", self.id, self.title)
    }
}
