use std::cell::Cell;

thread_local! {
    static SHOW_DETAILS: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn get() -> bool {
    SHOW_DETAILS.with(Cell::get)
}

pub(crate) fn set(value: bool) {
    SHOW_DETAILS.with(|cell| cell.set(value));
}
