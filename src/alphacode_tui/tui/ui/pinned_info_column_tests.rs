use super::*;

#[test]
fn pinned_info_column_is_carved_off_the_right_edge() {
    let area = Rect::new(2, 1, 120, 40);
    let (chat, column) = split_pinned_info_column(area, Some(40));
    assert_eq!(chat, Rect::new(2, 1, 80, 40));
    assert_eq!(column, Some(Rect::new(82, 1, 40, 40)));
}

#[test]
fn no_pinned_info_column_leaves_the_area_alone() {
    let area = Rect::new(0, 0, 30, 10);
    assert_eq!(split_pinned_info_column(area, None), (area, None));
    assert_eq!(split_pinned_info_column(area, Some(30)), (area, None));
}
