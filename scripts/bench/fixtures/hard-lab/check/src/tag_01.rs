use hard_dom::Node;

pub fn tag_01(node: &Node) -> String {
    node.tag.clone()
}

pub fn same_tag_01(a: &Node, b: &Node) -> bool {
    a.tag == b.tag
}
