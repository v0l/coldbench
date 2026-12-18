use std::fs;

fn workflow() -> String {
    fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/.github/workflows/release.yml")).unwrap()
}

#[test]
fn manual_run_takes_the_tag_from_an_input() {
    let text = workflow();
    assert!(text.contains("workflow_dispatch:\n    inputs:\n      tag:"));
    assert!(!text.contains("GITHUB_REF_NAME"));
    assert!(!text.contains("github.ref_name }}/") && !text.contains("${{ github.ref_name }}-"));
}

#[test]
fn every_checkout_uses_the_tag_input() {
    let text = workflow();
    let checkouts = text.matches("actions/checkout@v4").count();
    let refs = text.matches("ref: ${{ github.event.inputs.tag || github.ref }}").count();
    assert_eq!(checkouts, refs);
}

#[test]
fn publishing_stays_on_tag_pushes() {
    let text = workflow();
    assert!(text.contains("if: startsWith(github.ref, 'refs/tags/')"));
}
