use pretty_assertions::assert_eq;
use sigmaos_join::join_lines;

#[test]
fn joins_on_first_field() {
    let f1 = vec!["1 a".to_string(), "2 b".to_string()];
    let f2 = vec!["1 x".to_string(), "2 y".to_string()];
    let out = join_lines(&f1, &f2, None, 1, 1);
    assert_eq!(out, vec!["a x".to_string(), "b y".to_string()]);
}

#[test]
fn joins_with_sep() {
    let f1 = vec!["1,a".to_string()];
    let f2 = vec!["1,x".to_string()];
    let out = join_lines(&f1, &f2, Some(','), 1, 1);
    assert_eq!(out, vec!["a,x".to_string()]);
}
