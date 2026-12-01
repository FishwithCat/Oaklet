use crate::Ticket;

pub fn render_09(ticket: &Ticket) -> String {
    format!("{}:{}", ticket.id, ticket.title)
}

pub fn label_09(ticket: &Ticket) -> String {
    ticket.label()
}

pub fn make_09(id: u32) -> Ticket {
    Ticket::new(id, "route")
}
