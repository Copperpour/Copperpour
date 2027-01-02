use super::BoundedList;

#[test]
fn bounded_response_limit_accepts_integral_numbers_and_refuses_bad_direct_calls() {
    for (args, expected) in [
        (serde_json::json!({}), 50),
        (serde_json::json!({"limit":0}), 0),
        (serde_json::json!({"limit":1.0}), 1),
        (serde_json::json!({"limit": u64::MAX}), usize::MAX),
    ] {
        assert_eq!(super::response_limit(&args, 50).unwrap(), expected);
    }
    for limit in [
        serde_json::json!(-1),
        serde_json::json!(1.5),
        serde_json::json!(null),
        serde_json::json!("1"),
        serde_json::json!(true),
    ] {
        assert!(super::response_limit(&serde_json::json!({"limit": limit}), 50).is_err());
    }
}

#[test]
fn a_list_over_its_limit_shows_the_first_entries_and_counts_them_all() {
    assert_eq!(
        BoundedList::new(&[1, 2, 3], 2),
        BoundedList {
            count: 3,
            shown: 2,
            truncated: true,
            items: &[1, 2],
        }
    );
}

#[test]
fn a_list_within_its_limit_is_shown_whole() {
    for limit in [3, 4, usize::MAX] {
        assert_eq!(
            BoundedList::new(&[1, 2, 3], limit),
            BoundedList {
                count: 3,
                shown: 3,
                truncated: false,
                items: &[1, 2, 3],
            },
            "limit {limit}"
        );
    }
}

#[test]
fn a_limit_of_zero_shows_only_the_count() {
    assert_eq!(
        BoundedList::new(&[1, 2, 3], 0),
        BoundedList {
            count: 3,
            shown: 0,
            truncated: true,
            items: &[],
        }
    );
    assert!(!BoundedList::<i32>::new(&[], 0).truncated);
}
