use hard_ast::*;

pub fn emit_08(node: &Node) -> String {
    format!("{},", node.id)
}

pub fn id_08(node: &Node) -> u32 {
    node.id
}

pub fn pair_08(a: &Node, b: &Node) -> u32 {
    a.id + b.id
}
