use crate::Ticket;

pub fn render_04(ticket: &Ticket) -> String {
    format!("{}:{}", ticket.id, ticket.title)
}

pub fn label_04(ticket: &Ticket) -> String {
    ticket.label()
}

pub fn make_04(id: u32) -> Ticket {
    Ticket::new(id, "route")
}
