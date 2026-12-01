pub trait Summary {
    fn render(&self) -> String;
}

pub struct Article {
    pub title: String,
}

pub struct Comment {
    pub body: String,
}

impl Summary for Article {
    fn render(&self) -> String {
        format!("# {}", self.title)
    }
}

impl Summary for Comment {
    fn render(&self) -> String {
        self.body.clone()
    }
}

pub struct Draft {
    pub text: String,
}

impl Draft {
    pub fn render(&self) -> String {
        self.text.clone()
    }
}

pub fn describe_all(items: &[&dyn Summary]) -> String {
    items
        .iter()
        .map(|item| item.render())
        .collect::<Vec<_>>()
        .join("\n")
}
