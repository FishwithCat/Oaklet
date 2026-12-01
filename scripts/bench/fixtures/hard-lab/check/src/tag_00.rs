use hard_dom::Node;

pub fn tag_00(node: &Node) -> String {
    node.tag.clone()
}

pub fn same_tag_00(a: &Node, b: &Node) -> bool {
    a.tag == b.tag
}
