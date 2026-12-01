pub struct Order {
    pub total: u32,
    pub currency: &'static str,
}

impl Order {
    pub fn with_total(total: u32) -> Self {
        Self {
            total,
            currency: "USD",
        }
    }

    pub fn total_cents(&self) -> u32 {
        self.total * 100
    }
}

pub struct Invoice {
    pub total: u32,
}

impl Invoice {
    pub fn total_cents(&self) -> u32 {
        self.total * 100
    }
}

pub struct Ticket {
    pub title: String,
}

impl Ticket {
    pub fn new(title: &str) -> Self {
        Self {
            title: title.to_string(),
        }
    }
}
