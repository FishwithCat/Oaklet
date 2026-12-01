use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Order {
    pub total: u32,
    pub currency: String,
}

impl Order {
    pub fn total_value(&self) -> u32 {
        self.total
    }

    pub fn new(total: u32, currency: &str) -> Self {
        Self {
            total,
            currency: currency.to_string(),
        }
    }
}

pub fn to_json(order: &Order) -> String {
    serde_json::to_string(order).unwrap()
}

pub fn from_json(text: &str) -> Order {
    serde_json::from_str(text).unwrap()
}
