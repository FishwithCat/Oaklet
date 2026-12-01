use hard_ast::Node;

pub fn visit_03(node: &Node) -> u32 {
    node.id + 3
}

pub fn count_03(nodes: &[Node]) -> usize {
    nodes.len()
}

pub fn make_03(id: u32) -> Node {
    Node::new(id)
}
