use crate::Ticket;

pub fn render_07(ticket: &Ticket) -> String {
    format!("{}:{}", ticket.id, ticket.title)
}

pub fn label_07(ticket: &Ticket) -> String {
    ticket.label()
}

pub fn make_07(id: u32) -> Ticket {
    Ticket::new(id, "route")
}
