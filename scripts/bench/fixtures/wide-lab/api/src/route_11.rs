use crate::Ticket;

pub fn render_11(ticket: &Ticket) -> String {
    format!("{}:{}", ticket.id, ticket.title)
}

pub fn label_11(ticket: &Ticket) -> String {
    ticket.label()
}

pub fn make_11(id: u32) -> Ticket {
    Ticket::new(id, "route")
}
