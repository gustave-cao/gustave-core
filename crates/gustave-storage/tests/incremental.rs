//! Measures incremental saves on a large document with a large blob: after editing one
//! object, only that row is written, and the in-place saves do not copy the blob.

use gustave_document::{DocError, Value};
use gustave_storage::{Store, load, save_atomic, save_incremental};
use gustave_testkit::DocBuilder;
use std::time::Instant;

#[test]
fn one_edit_in_a_large_file_writes_one_row() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("big.gustave");
    let mut b = DocBuilder::new("Large");
    for i in 0..10_000 {
        b = b.object(
            "design.box",
            &format!("Box{i}"),
            [
                ("width", Value::Expr(format!("{i} mm + 1 mm"))),
                ("note", Value::Text("x".repeat(64))),
            ],
        );
    }
    let mut doc = b.build();
    let (mut store, created) = Store::create(&path, &doc).expect("create");
    assert_eq!(created.objects_inserted, 10_000);
    store.add_blob(vec![42u8; 8 * 1024 * 1024]);
    store.save(&doc).expect("blob");

    let id = doc.by_name("Box5000").expect("box").id;
    let edit = |doc: &mut gustave_document::Document, v: &str| {
        doc.transact("edit", "test", |tx| {
            tx.set(id, "width", Some(Value::Expr(v.into())))?;
            Ok::<_, DocError>(())
        })
        .expect("edit");
    };

    edit(&mut doc, "1 mm");
    let t = Instant::now();
    let atomic = save_atomic(&doc, &path).expect("atomic");
    let t_atomic = t.elapsed();
    assert_eq!(atomic.objects_updated, 1);
    assert_eq!(atomic.rows_changed, 2);
    assert!(
        atomic.bytes_copied > 8 * 1024 * 1024,
        "copies the whole file"
    );

    edit(&mut doc, "2 mm");
    let t = Instant::now();
    let in_place = save_incremental(&doc, &path).expect("in place");
    let t_in_place = t.elapsed();
    assert_eq!(in_place.objects_updated, 1);
    assert_eq!(in_place.objects_unchanged, 9_999);
    assert_eq!(in_place.rows_changed, 2);
    assert_eq!(in_place.bytes_copied, 0);

    edit(&mut doc, "3 mm");
    let t = Instant::now();
    let cached = store.save(&doc).expect("store");
    let t_cached = t.elapsed();
    assert_eq!(cached.rows_changed, 2);

    eprintln!(
        "10 000 objects + 8 MiB blob, one edit: atomic copy {t_atomic:?} \
         ({} bytes copied), in place {t_in_place:?}, store {t_cached:?}",
        atomic.bytes_copied
    );
    assert_eq!(load(&path).expect("load"), doc);
}
