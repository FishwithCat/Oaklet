pub struct Report {
    pub title: String,
    pub lines: Vec<String>,
}

pub struct Invoice {
    pub number: u32,
    pub total: u32,
}

impl Report {
    pub fn heading(&self) -> String {
        self.title.clone()
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn body(&self) -> String {
        self.lines.join("\n")
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn preview(&self) -> String {
        self.lines.first().cloned().unwrap_or_default()
    }

    pub fn push<T: Into<String>>(&mut self, value: T) {
        self.lines.push(value.into());
    }
}

impl Invoice {
    pub fn heading(&self) -> String {
        format!("#{}", self.number)
    }

    pub fn line_count(&self) -> usize {
        1
    }

    pub fn body(&self) -> String {
        format!("total {}", self.total)
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn preview(&self) -> String {
        self.body()
    }
}

pub struct Draft {
    pub lines: Vec<String>,
}

impl Draft {
    pub fn heading(&self) -> String {
        "Draft".to_string()
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn body(&self) -> String {
        self.lines.join("\n")
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn preview(&self) -> String {
        self.lines.first().cloned().unwrap_or_default()
    }

    pub fn push<T: Into<String>>(&mut self, value: T) {
        self.lines.push(value.into());
    }
}

pub fn print_summary(item: &Report) -> String {
    format!("{}|{}", item.heading(), item.line_count())
}
