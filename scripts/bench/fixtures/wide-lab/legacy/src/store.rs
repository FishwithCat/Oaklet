use crate::Ticket;

pub fn store(ticket: &Ticket) -> String {
    ticket.code()
}

pub fn make(id: u32) -> Ticket {
    Ticket::new(id)
}

pub fn list(tickets: &[Ticket]) -> usize {
    tickets.len()
}
