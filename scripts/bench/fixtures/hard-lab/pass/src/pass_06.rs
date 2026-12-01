use hard_ast::Node;

pub fn visit_06(node: &Node) -> u32 {
    node.id + 6
}

pub fn count_06(nodes: &[Node]) -> usize {
    nodes.len()
}

pub fn make_06(id: u32) -> Node {
    Node::new(id)
}
