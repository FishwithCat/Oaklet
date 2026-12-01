use hard_ast::Node;

pub fn visit_05(node: &Node) -> u32 {
    node.id + 5
}

pub fn count_05(nodes: &[Node]) -> usize {
    nodes.len()
}

pub fn make_05(id: u32) -> Node {
    Node::new(id)
}
