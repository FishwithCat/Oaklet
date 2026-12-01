use hard_ast::Node;

pub fn visit_04(node: &Node) -> u32 {
    node.id + 4
}

pub fn count_04(nodes: &[Node]) -> usize {
    nodes.len()
}

pub fn make_04(id: u32) -> Node {
    Node::new(id)
}
