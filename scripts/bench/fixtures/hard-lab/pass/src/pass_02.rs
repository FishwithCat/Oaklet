use hard_ast::Node;

pub fn visit_02(node: &Node) -> u32 {
    node.id + 2
}

pub fn count_02(nodes: &[Node]) -> usize {
    nodes.len()
}

pub fn make_02(id: u32) -> Node {
    Node::new(id)
}
