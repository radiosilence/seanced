//! A list that can be thousands long, whole on its page. The page opens on the head of it, and the rest comes by itself and
//! is put after that a piece at a time (`Address::rest`): a phone given thousands of rows at once hears no tap until it
//! has laid them out.

use std::collections::HashMap;

/// Rows in a piece.
pub(in crate::web) const PIECE: usize = 24;

/// The fewest rows a page opens on: more than a large window shows.
pub(in crate::web) const HEAD: usize = 3 * PIECE;

/// The `id` of what the rest is put in, for the template.
pub(in crate::web) const REST: &str = "rest";

/// How many of the rows with these keys are in each piece of their list, the head first, for a list that new rows come to
/// the head of. `was` has the keys that it had, each with the number of its piece. A piece is put in by itself, and with it
/// goes what is ticked or typed in a row that was in another, so a row stays in its own while others come and go.
pub(in crate::web) fn cut<'a>(
    keys: impl DoubleEndedIterator<Item = &'a str> + ExactSizeIterator,
    was: &HashMap<&str, usize>,
) -> Vec<usize> {
    let total = keys.len();
    let mut last = was.values().max().copied().unwrap_or_default();
    let mut pieces = vec![0; last + 1];
    for key in keys.rev() {
        last = was.get(key).map_or(last, |&piece| piece.min(last));
        pieces[last] += 1;
    }
    pieces.retain(|&rows| rows > 0);
    let fits = pieces.split_first().is_some_and(|(&head, rest)| {
        (HEAD / 2..=2 * HEAD).contains(&head) && rest.iter().all(|&rows| rows <= 2 * PIECE)
    });
    if fits {
        return pieces;
    }
    let past = total.saturating_sub(HEAD);
    let head = total.min(HEAD) + past % PIECE;
    [vec![head], vec![PIECE; past / PIECE]].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered<'a>(keys: &[&'a str], pieces: &[usize]) -> HashMap<&'a str, usize> {
        let numbers = pieces.iter().enumerate();
        let numbers = numbers.flat_map(|(n, &rows)| std::iter::repeat_n(n, rows));
        keys.iter().copied().zip(numbers).collect()
    }

    #[test]
    fn a_row_stays_in_its_piece_while_others_come_and_go() {
        let keys: Vec<String> = (0..300).map(|n| n.to_string()).collect();
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let cut = |keys: &[&str], was: &HashMap<&str, usize>| {
            let pieces = cut(keys.iter().copied(), was);
            assert_eq!(pieces.iter().sum::<usize>(), keys.len());
            pieces
        };
        let none = HashMap::new();
        assert_eq!(cut(&[], &none), [0]);
        assert_eq!(cut(&keys[..50], &none), [50]);
        assert_eq!(cut(&keys[..144], &none), [144]);
        assert_eq!(cut(&keys[..145], &none), [73, 24, 24, 24]);

        // 250 of them, and then one from the middle of the third piece fewer.
        let had = &keys[50..];
        let pieces = cut(had, &none);
        assert_eq!(pieces, [82, 24, 24, 24, 24, 24, 24, 24]);
        let was = numbered(had, &pieces);
        let fewer = [&had[..120], &had[121..]].concat();
        assert_eq!(cut(&fewer, &was), [82, 24, 23, 24, 24, 24, 24, 24]);
        // The first of a piece, too.
        let fewer = [&had[..106], &had[107..]].concat();
        assert_eq!(cut(&fewer, &was), [82, 24, 23, 24, 24, 24, 24, 24]);
        // Fifty come to the head, and one from the end does.
        assert_eq!(cut(&keys, &was)[..2], [132, 24]);
        let moved = [&had[249..], &had[..249]].concat();
        assert_eq!(cut(&moved, &was), [83, 24, 24, 24, 24, 24, 24, 23]);
        // A head that is too long or too short is cut afresh.
        let was = numbered(had, &[20, 230]);
        assert_eq!(cut(had, &was), pieces);
        assert_eq!(cut(&keys, &numbered(had, &[96, 154])), cut(&keys, &none));
    }
}
