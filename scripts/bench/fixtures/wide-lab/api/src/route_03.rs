use crate::Ticket;

pub fn render_03(ticket: &Ticket) -> String {
    format!("{}:{}", ticket.id, ticket.title)
}

pub fn label_03(ticket: &Ticket) -> String {
    ticket.label()
}

pub fn make_03(id: u32) -> Ticket {
    Ticket::new(id, "route")
}
