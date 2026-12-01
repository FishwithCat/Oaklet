use hard_dom::Node;

pub fn tag_02(node: &Node) -> String {
    node.tag.clone()
}

pub fn same_tag_02(a: &Node, b: &Node) -> bool {
    a.tag == b.tag
}
