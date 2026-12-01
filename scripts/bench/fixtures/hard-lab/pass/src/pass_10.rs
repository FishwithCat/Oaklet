use hard_ast::Node;

pub fn visit_10(node: &Node) -> u32 {
    node.id + 10
}

pub fn count_10(nodes: &[Node]) -> usize {
    nodes.len()
}

pub fn make_10(id: u32) -> Node {
    Node::new(id)
}
