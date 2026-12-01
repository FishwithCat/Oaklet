use crate::Ticket;

pub fn render_06(ticket: &Ticket) -> String {
    format!("{}:{}", ticket.id, ticket.title)
}

pub fn label_06(ticket: &Ticket) -> String {
    ticket.label()
}

pub fn make_06(id: u32) -> Ticket {
    Ticket::new(id, "route")
}
