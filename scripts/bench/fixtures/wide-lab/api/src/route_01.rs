use crate::Ticket;

pub fn render_01(ticket: &Ticket) -> String {
    format!("{}:{}", ticket.id, ticket.title)
}

pub fn label_01(ticket: &Ticket) -> String {
    ticket.label()
}

pub fn make_01(id: u32) -> Ticket {
    Ticket::new(id, "route")
}
