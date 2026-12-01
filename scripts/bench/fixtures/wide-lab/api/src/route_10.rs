use crate::Ticket;

pub fn render_10(ticket: &Ticket) -> String {
    format!("{}:{}", ticket.id, ticket.title)
}

pub fn label_10(ticket: &Ticket) -> String {
    ticket.label()
}

pub fn make_10(id: u32) -> Ticket {
    Ticket::new(id, "route")
}
