//! The order things are listed in: what uses the others first, and what the
//! others use after them, so that reading down a card goes from the outside
//! of the code to what it all rests on.

/// Puts `n` things, given largest first, in an order where each comes before
/// what it uses. `links` are from, to and how often. Where things use each
/// other in a ring, the uses that go against the order are the fewest.
pub fn users_first(n: usize, links: &[(usize, usize, u64)]) -> Vec<usize> {
    let mut uses = vec![vec![0u64; n]; n];
    for &(from, to, times) in links {
        if from != to {
            uses[from][to] += times;
        }
    }
    let depth = depths(&uses);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(depth[i]), i));
    settle(&mut order, &uses);
    order
}

/// How many of the others stand one on another under each, once the lightest
/// use in every ring has been left out.
fn depths(uses: &[Vec<u64>]) -> Vec<usize> {
    let n = uses.len();
    // Of two that use each other, the one that does so more is above.
    let mut out: Vec<Vec<usize>> = (0..n).map(|a| (0..n).filter(|&b| uses[a][b] > 0 && (uses[a][b], b) > (uses[b][a], a)).collect()).collect();
    while let Some(ring) = ring(&out) {
        let (a, b) = ring.iter().copied().zip(ring.iter().copied().cycle().skip(1)).min_by_key(|&(a, b)| (uses[a][b], a, b)).expect("a ring has two or more in it");
        out[a].retain(|&x| x != b);
    }
    fn under(i: usize, out: &[Vec<usize>], known: &mut [Option<usize>]) -> usize {
        if let Some(d) = known[i] {
            return d;
        }
        let d = out[i].iter().map(|&b| under(b, out, known) + 1).max().unwrap_or(0);
        known[i] = Some(d);
        d
    }
    let mut known = vec![None; n];
    (0..n).map(|i| under(i, &out, &mut known)).collect()
}

/// Some ring of things that use each other, if there is one left.
fn ring(out: &[Vec<usize>]) -> Option<Vec<usize>> {
    #[derive(Clone, Copy, PartialEq)]
    enum Seen {
        No,
        On,
        Done,
    }
    fn walk(at: usize, out: &[Vec<usize>], seen: &mut [Seen], way: &mut Vec<usize>) -> Option<Vec<usize>> {
        seen[at] = Seen::On;
        way.push(at);
        for &next in &out[at] {
            if seen[next] == Seen::On {
                let from = way.iter().position(|&w| w == next).expect("it is on the way");
                return Some(way[from..].to_vec());
            }
            if seen[next] == Seen::No
                && let Some(found) = walk(next, out, seen, way)
            {
                return Some(found);
            }
        }
        way.pop();
        seen[at] = Seen::Done;
        None
    }
    let mut seen = vec![Seen::No; out.len()];
    (0..out.len()).find_map(|i| if seen[i] == Seen::No { walk(i, out, &mut seen, &mut Vec::new()) } else { None })
}

/// Moves each to where the fewest uses go against the order, as long as that
/// makes it better.
fn settle(order: &mut Vec<usize>, uses: &[Vec<u64>]) {
    // It can only get better, but a move that gains nothing could go on for ever.
    for _ in 0..order.len().max(1) {
        let mut moved = false;
        for i in 0..order.len() {
            // By item, so that each is tried once a round wherever it is now.
            let at = order.iter().position(|&x| x == i).expect("all are in it");
            let others: Vec<usize> = order.iter().copied().filter(|&x| x != i).collect();
            // Before all of them, whatever uses it is below it; from there on
            // each it passes changes that by the two of them.
            let mut costs = vec![others.iter().map(|&x| uses[x][i]).sum::<u64>()];
            for &x in &others {
                costs.push(costs[costs.len() - 1] - uses[x][i] + uses[i][x]);
            }
            let (place, &best) = costs.iter().enumerate().min_by_key(|(place, cost)| (**cost, place.abs_diff(at))).expect("there is somewhere to be");
            if best < costs[at] {
                order.remove(at);
                order.insert(place, i);
                moved = true;
            }
        }
        if !moved {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_uses_the_others_comes_first() {
        // 2 uses 0, which uses 1; 3 has to do with none of them.
        assert_eq!(users_first(4, &[(2, 0, 5), (0, 1, 3)]), [2, 0, 1, 3]);
        assert_eq!(users_first(3, &[]), [0, 1, 2], "by size where nothing is known");
        assert!(users_first(0, &[]).is_empty());
    }

    #[test]
    fn a_ring_is_cut_where_it_is_used_least() {
        assert_eq!(users_first(3, &[(0, 1, 9), (1, 2, 8), (2, 0, 1)]), [0, 1, 2]);
        assert_eq!(users_first(2, &[(0, 1, 2), (1, 0, 7)]), [1, 0]);
    }

    #[test]
    fn as_few_uses_as_can_be_go_against_the_order() {
        // Many rings through one another: compared with every order there is.
        let n = 6;
        let links: Vec<(usize, usize, u64)> = (0..n).flat_map(|a| (0..n).filter(move |&b| a != b).map(move |b| (a, b, ((a * 7 + b * 13) % 11) as u64))).collect();
        let against = |order: &[usize]| -> u64 {
            let at = |i| order.iter().position(|&x| x == i).unwrap();
            links.iter().filter(|l| at(l.0) > at(l.1)).map(|l| l.2).sum()
        };
        fn all(left: Vec<usize>, so_far: Vec<usize>, each: &mut dyn FnMut(&[usize])) {
            if left.is_empty() {
                each(&so_far);
            }
            for &i in &left {
                all(left.iter().copied().filter(|&x| x != i).collect(), [so_far.clone(), vec![i]].concat(), each);
            }
        }
        let mut least = u64::MAX;
        all((0..n).collect(), Vec::new(), &mut |order| least = least.min(against(order)));
        let found = against(&users_first(n, &links));
        assert!(found <= least + least / 5, "{found} against the order, and {least} would do");
    }
}
