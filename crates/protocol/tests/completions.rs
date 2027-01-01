//! The budget of a completion reply (`CompletionBudget`): whatever the completer admits, the reply fits
//! one frame.

use tower_protocol::{
    Candidate, CandidateKind, CompletionBudget, MAX_CANDIDATES, MAX_PAYLOAD, ShellCompletions,
};

/// What a reply with these candidates takes, by postcard itself, with the widest numbers.
fn encoded_size(texts: &[&str], common_prefix: &str) -> usize {
    let mut candidates = heapless::Vec::new();
    for &text in texts {
        candidates
            .push(Candidate {
                text,
                kind: CandidateKind::Value,
            })
            .unwrap();
    }
    let reply = ShellCompletions {
        req_id: u16::MAX,
        token_start: u16::MAX,
        common_prefix,
        candidates,
        more: true,
    };
    postcard::to_allocvec(&reply).unwrap().len()
}

#[test]
fn every_reply_fits_one_frame() {
    // 16 candidates of 20 characters: what used to overflow the frame.
    let long: Vec<String> = (0..MAX_CANDIDATES)
        .map(|i| format!("very-long-setting-{i:02}"))
        .collect();
    let mut b = CompletionBudget::new();
    let admitted: Vec<&str> = long
        .iter()
        .map(String::as_str)
        .take_while(|c| b.try_add(c.len()))
        .collect();
    assert!(admitted.len() < MAX_CANDIDATES, "the budget must stop early");
    // The common prefix is at most the first candidate.
    assert_eq!(encoded_size(&admitted, admitted[0]), b.used());
    assert!(encoded_size(&admitted, "very-long-setting-") < b.used());
    assert!(b.used() <= MAX_PAYLOAD);
    // No more would have fit.
    let mut all = admitted.clone();
    all.push(&long[admitted.len()]);
    assert!(encoded_size(&all, all[0]) > MAX_PAYLOAD);

    // Short names (the SDK's tree) all fit.
    let mut b = CompletionBudget::new();
    assert!((0..MAX_CANDIDATES).all(|_| b.try_add(8)));
}

/// A length of 128 and more takes two bytes, in the candidate and in the prefix.
#[test]
fn long_names_are_counted_like_postcard_counts_them() {
    for len in [1, 126, 127, 128, 129, 200] {
        let name = "n".repeat(len);
        let mut b = CompletionBudget::with_room(1000);
        assert!(b.try_add(len));
        assert_eq!(b.used(), encoded_size(&[&name], &name), "{len}");
        assert!(b.try_add(len));
        assert_eq!(b.used(), encoded_size(&[&name, &name], &name), "two of {len}");
    }
}

/// The accounting to the byte. An empty reply is 9 bytes; the first candidate of
/// one character costs 4 more (its length byte, the character and its kind, and the same
/// character again as the worst-case common prefix, whose own length byte is in the 9); a
/// further one costs 3. A reply that fits exactly is taken, one byte less is not.
#[test]
fn a_reply_that_fits_exactly_is_taken() {
    assert_eq!(encoded_size(&[], ""), 9);
    let mut exact = CompletionBudget::with_room(9 + 4);
    assert!(exact.try_add(1), "an exact fit is a fit");
    assert_eq!(exact.used(), 13);
    assert!(!exact.try_add(1), "full");
    assert!(
        !CompletionBudget::with_room(9 + 4 - 1).try_add(1),
        "one byte short"
    );
    let mut two = CompletionBudget::with_room(9 + 4 + 3);
    assert!(two.try_add(1) && two.try_add(1));
    assert_eq!(two.used(), 16);
    assert!(!two.try_add(1));
    // A refused candidate is not accounted: a shorter one after it may still fit.
    let mut b = CompletionBudget::with_room(9 + 4 + 3);
    assert!(b.try_add(1));
    assert!(!b.try_add(10));
    assert!(b.try_add(1));
}
