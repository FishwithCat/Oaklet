use wide_api::Ticket;

pub fn batch_label(tickets: &[Ticket]) -> String {
    tickets
        .iter()
        .map(|ticket| ticket.label())
        .collect::<Vec<_>>()
        .join(",")
}

pub fn first(tickets: &[Ticket]) -> Option<String> {
    tickets.first().map(|ticket| ticket.label())
}
