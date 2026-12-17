use super::*;

#[test]
fn pinned_info_column_is_carved_off_the_right_edge() {
    let area = Rect::new(2, 1, 120, 40);
    let (chat, column, scrollbar) = split_pinned_info_column(area, Some(40), false);
    assert_eq!(chat, Rect::new(2, 1, 80, 40));
    assert_eq!(column, Some(Rect::new(82, 1, 40, 40)));
    assert_eq!(scrollbar, None);
}

#[test]
fn no_pinned_info_column_leaves_the_area_alone() {
    let area = Rect::new(0, 0, 30, 10);
    assert_eq!(
        split_pinned_info_column(area, None, false),
        (area, None, None)
    );
    assert_eq!(
        split_pinned_info_column(area, Some(30), false),
        (area, None, None)
    );
}

#[test]
fn pinned_column_stays_adjacent_to_transcript_and_scrollbar_moves_to_outer_edge() {
    let area = Rect::new(2, 1, 120, 40);
    let (chat, column, scrollbar) = split_pinned_info_column(area, Some(40), true);
    assert_eq!(chat, Rect::new(2, 1, 79, 40));
    assert_eq!(column, Some(Rect::new(81, 1, 40, 40)));
    assert_eq!(scrollbar, Some(Rect::new(121, 1, 1, 40)));
    assert_eq!(chat.right(), column.expect("pinned column").x);
    assert_eq!(
        column.expect("pinned column").right(),
        scrollbar.expect("scrollbar").x
    );
}
