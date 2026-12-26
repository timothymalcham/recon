//! Where the children of one container go: rows that read in the direction
//! the code depends, users above what they use.

/// How many cards go side by side for `count` children. Cards are about four
/// times as wide as they are tall, so a container looks balanced with fewer
/// columns than rows.
pub fn columns(count: usize) -> usize {
    ((count as f32 * 0.45).sqrt().ceil() as usize).clamp(1, 10)
}

/// Rows of child positions. `links` are (from, to, weight) between children;
/// a child marked `last` (test code) goes after everything else whatever it
/// depends on, and so does a child no link touches.
pub fn arrange(count: usize, links: &[(usize, usize, u64)], last: &[bool]) -> Vec<Vec<usize>> {
    let cols = columns(count);
    let mut outs: Vec<Vec<(usize, u64)>> = vec![Vec::new(); count];
    let mut ins: Vec<Vec<(usize, u64)>> = vec![Vec::new(); count];
    for &(from, to, weight) in links {
        if from != to && !last[from] && !last[to] {
            outs[from].push((to, weight));
            ins[to].push((from, weight));
        }
    }
    let linked: Vec<bool> = (0..count).map(|i| !outs[i].is_empty() || !ins[i].is_empty()).collect();

    // An order with as much dependency weight as possible pointing forward.
    // Things nothing uses come first, things that use nothing last, and
    // inside a cycle whatever gives more than it takes goes first.
    let mut out_w: Vec<u64> = outs.iter().map(|v| v.iter().map(|l| l.1).sum()).collect();
    let mut in_w: Vec<u64> = ins.iter().map(|v| v.iter().map(|l| l.1).sum()).collect();
    let mut left: Vec<bool> = linked.clone();
    let mut remaining = left.iter().filter(|l| **l).count();
    let (mut front, mut back): (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
    while remaining > 0 {
        let pick = (0..count)
            .filter(|&i| left[i])
            .find(|&i| in_w[i] == 0)
            .map(|i| (i, true))
            .or_else(|| (0..count).filter(|&i| left[i]).find(|&i| out_w[i] == 0).map(|i| (i, false)))
            .unwrap_or_else(|| {
                let best = (0..count)
                    .filter(|&i| left[i])
                    .max_by_key(|&i| (out_w[i] as i128 - in_w[i] as i128, std::cmp::Reverse(i)))
                    .expect("something remains");
                (best, true)
            });
        let (node, to_front) = pick;
        left[node] = false;
        remaining -= 1;
        for &(to, weight) in &outs[node] {
            in_w[to] = in_w[to].saturating_sub(weight);
        }
        for &(from, weight) in &ins[node] {
            out_w[from] = out_w[from].saturating_sub(weight);
        }
        if to_front { front.push(node) } else { back.push(node) }
    }
    back.reverse();
    front.extend(back);
    let order = front;
    let mut at = vec![usize::MAX; count];
    for (i, &node) in order.iter().enumerate() {
        at[node] = i;
    }

    // A node sits one layer below the deepest node that uses it. A use that
    // is faint beside the node's strongest link (under a twentieth of it) does
    // not push it down: one stray reference should not move a whole package.
    let mut layer = vec![0usize; count];
    for &node in &order {
        let strongest = ins[node].iter().chain(&outs[node]).map(|l| l.1).max().unwrap_or(0);
        layer[node] = ins[node]
            .iter()
            .filter(|(from, weight)| at[*from] < at[node] && weight * 20 >= strongest)
            .map(|(from, _)| layer[*from] + 1)
            .max()
            .unwrap_or(0);
    }
    let mut sorted: Vec<usize> = order.clone();
    sorted.sort_by_key(|&n| (layer[n], n));

    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut row: Vec<usize> = Vec::new();
    let mut row_layer = 0;
    for node in sorted {
        // A new layer starts a new row once the row is worth leaving.
        if row.len() == cols || (layer[node] != row_layer && row.len() * 2 >= cols) {
            rows.push(std::mem::take(&mut row));
        }
        row_layer = layer[node];
        row.push(node);
    }
    if !row.is_empty() {
        rows.push(row);
    }
    let mut loose: Vec<usize> = (0..count).filter(|&i| !linked[i]).collect();
    loose.sort_by_key(|&i| (last[i], i));
    rows.extend(loose.chunks(cols).map(|c| c.to_vec()));
    rows
}

/// Fits a saved arrangement to the children there are now. Children that are
/// still there keep their places, ones that went leave a gap that closes,
/// and new ones go on the end. This is what keeps the map where it was.
pub fn restore(saved: &[Vec<usize>], count: usize) -> Vec<Vec<usize>> {
    let cols = columns(count);
    let mut seen = vec![false; count];
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for row in saved {
        let kept: Vec<usize> = row.iter().copied().filter(|&c| c < count && !std::mem::replace(&mut seen[c], true)).collect();
        if !kept.is_empty() {
            rows.push(kept);
        }
    }
    for child in (0..count).filter(|&c| !seen[c]) {
        match rows.last_mut() {
            Some(row) if row.len() < cols => row.push(child),
            _ => rows.push(vec![child]),
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_of(rows: &[Vec<usize>], node: usize) -> usize {
        rows.iter().position(|r| r.contains(&node)).expect("every child is placed")
    }

    #[test]
    fn every_child_is_placed_once() {
        let links = [(0, 1, 5), (1, 2, 5), (2, 0, 1), (3, 1, 2)];
        let rows = arrange(7, &links, &[false; 7]);
        let mut all: Vec<usize> = rows.iter().flatten().copied().collect();
        all.sort_unstable();
        assert_eq!(all, (0..7).collect::<Vec<_>>());
        assert!(rows.iter().all(|r| !r.is_empty() && r.len() <= columns(7)));
    }

    #[test]
    fn users_sit_above_what_they_use() {
        // app → service → store, twelve children so that rows are three wide.
        let mut links = vec![(0, 1, 10), (1, 2, 10), (0, 2, 3)];
        links.extend((3..12).map(|i| (i, 2, 1)));
        let rows = arrange(12, &links, &[false; 12]);
        assert!(row_of(&rows, 0) < row_of(&rows, 2), "{rows:?}");
        assert!(row_of(&rows, 1) <= row_of(&rows, 2), "{rows:?}");
        assert_eq!(rows.last().unwrap().last(), Some(&2), "what everything uses comes last: {rows:?}");
    }

    #[test]
    fn a_cycle_does_not_hang_and_tests_go_last() {
        let links = [(0, 1, 4), (1, 0, 3), (2, 0, 9)];
        let rows = arrange(4, &links, &[false, false, true, false]);
        let flat: Vec<usize> = rows.iter().flatten().copied().collect();
        assert_eq!(flat.len(), 4);
        assert!(flat.iter().position(|&n| n == 2) > flat.iter().position(|&n| n == 1), "tests after code: {rows:?}");
    }

    #[test]
    fn a_saved_arrangement_survives_changes() {
        // Child 1 is gone (the list is one shorter and what was 3 is now 1),
        // which the caller expresses by index; here: saved names two children
        // that no longer exist and misses two new ones.
        let saved = vec![vec![2, 9], vec![0, 7], vec![1]];
        let rows = restore(&saved, 5);
        assert_eq!(rows[0], vec![2]);
        assert_eq!(rows[1], vec![0]);
        assert_eq!(rows[2], vec![1, 3], "new children join the end: {rows:?}");
        assert_eq!(rows[3], vec![4]);
    }
}
