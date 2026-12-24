//! A list that can be thousands long, whole on its page. The page opens on the head of it, and the rest comes by itself and
//! is put after that a piece at a time (`Address::rest`): a phone given thousands of rows at once hears no tap until it
//! has laid them out.

use std::slice::Chunks;

/// Rows in a piece.
const PIECE: usize = 24;

/// The fewest rows a page opens on: more than a large window shows.
const HEAD: usize = 3 * PIECE;

/// The `id` of what the rest is put in, for the template.
pub(in crate::web) const REST: &str = "rest";

/// How many of `total` rows the page opens on. The pieces are counted from the end of the list, so that a row more at
/// its head, as an import is, leaves them as they are.
pub(in crate::web) fn head(total: usize) -> usize {
    match total.checked_sub(HEAD) {
        Some(past) => HEAD + past % PIECE,
        None => total,
    }
}

/// What of `rows` is not in the head.
pub(in crate::web) fn rest<T>(rows: &[T]) -> Chunks<'_, T> {
    rows[head(rows.len())..].chunks(PIECE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_more_at_the_head_leaves_the_pieces_as_they_are() {
        let rows: Vec<usize> = (0..1000).collect();
        assert_eq!(rest(&rows[1..]).next(), rest(&rows).next());
        assert!(rest(&rows).all(|piece| piece.len() == PIECE));
        for total in 0..200 {
            let head = head(total);
            assert!(head == total || (HEAD..HEAD + PIECE).contains(&head));
            assert_eq!(head, super::head(head), "a head is all of itself");
        }
    }
}
