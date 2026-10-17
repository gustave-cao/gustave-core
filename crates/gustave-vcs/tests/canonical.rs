//! Canonical text form of a document covering every property type (snapshot): any change
//! of the `.gustaveproj/` format shows up as a reviewed diff of `tests/snapshots/`.

use gustave_testkit::{assert_snapshot, sample_document};
use gustave_vcs::project::{object_from_toml, object_to_toml, project_to_toml};

#[test]
fn sample_project_text_is_stable() {
    let doc = sample_document();
    let mut text = format!("# project.toml\n{}", project_to_toml(&doc));
    for o in doc.objects() {
        let file = object_to_toml(o);
        assert_eq!(&object_from_toml(&file, "x").expect("parse"), o);
        text.push_str(&format!("\n# objects/{}.toml\n{file}", o.id));
    }
    assert_snapshot!("sample-project", text);
}
