pub mod batch;

use wide_api::Ticket;

pub fn make(id: u32) -> Ticket {
    Ticket::new(id, "cli")
}

pub fn label(ticket: &Ticket) -> String {
    ticket.label()
}
