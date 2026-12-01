pub use crate::model::Ticket;

pub fn describe(ticket: &Ticket) -> String {
    ticket.title.clone()
}

pub fn sample() -> Ticket {
    Ticket::new("sample")
}
