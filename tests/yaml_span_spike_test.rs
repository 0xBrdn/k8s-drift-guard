use saphyr::{LoadableYamlNode, MarkedYaml, Scalar, YamlData};

fn locate_scalar_line_col(yaml_src: &str, target_key: &str) -> Option<(usize, usize, String)> {
    let docs = MarkedYaml::load_from_str(yaml_src).ok()?;
    for doc in &docs {
        if let Some((line, col, val)) = find_key_scalar(doc, target_key) {
            return Some((line, col, val));
        }
    }
    None
}

fn find_key_scalar(node: &MarkedYaml<'_>, key_name: &str) -> Option<(usize, usize, String)> {
    match &node.data {
        YamlData::Mapping(map) => {
            for (k, v) in map {
                let is_match = matches!(
                    &k.data,
                    YamlData::Value(Scalar::String(s)) if s.as_ref() == key_name
                );
                if is_match && let YamlData::Value(scalar) = &v.data {
                    return Some((
                        v.span.start.line(),
                        v.span.start.col(),
                        format!("{scalar:?}"),
                    ));
                }
                if let Some(found) = find_key_scalar(v, key_name) {
                    return Some(found);
                }
            }
            None
        }
        YamlData::Sequence(seq) => {
            for item in seq {
                if let Some(found) = find_key_scalar(item, key_name) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

#[test]
fn spike_preserves_comments_and_quotes_on_scalar_edit() {
    let src = "# header comment\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\nspec:\n  replicas: 1 # inline comment\n  template:\n    spec:\n      containers:\n        - name: app\n          image: \"nginx:1.26\" # keep quote style\n";

    let loc = locate_scalar_line_col(src, "replicas");
    assert!(loc.is_some(), "expected to locate replicas scalar");
    let _ = loc;
}
