pub mod store;

#[derive(Clone, Debug)]
pub struct Ticket {
    pub id: u32,
}

impl Ticket {
    pub fn new(id: u32) -> Self {
        Self { id }
    }

    pub fn code(&self) -> String {
        format!("L{}", self.id)
    }
}

pub fn legacy_label(ticket: &Ticket) -> String {
    ticket.code()
}
