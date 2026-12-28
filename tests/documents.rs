//! Compares the documents with the files that the tests build and run.
#![allow(clippy::panic, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

fn read(path: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

#[test]
fn the_guide_has_the_text_of_the_examples() {
    let guide = read("docs/guide.md");
    let blocks: Vec<&str> =
        guide.split("```rust\n").skip(1).map(|rest| rest.split_once("```").unwrap().0).collect();
    let examples =
        ["query", "edit", "write", "files", "pages", "draft", "publish", "memory_record"].map(
            |name| {
                let text = read(&format!("examples/{name}.rs"));
                // The comment of the file is not in the guide.
                text.split_once("\n\n").unwrap().1.to_owned()
            },
        );
    assert_eq!(blocks, examples);
}

#[test]
fn the_readme_has_the_text_of_the_first_examples() {
    for name in ["query", "edit"] {
        let example = read(&format!("examples/{name}.rs"));
        let code = example.split_once("\n\n").unwrap().1;
        assert!(read("README.md").contains(&format!("```rust\n{code}```\n")), "{name}");
    }
}
