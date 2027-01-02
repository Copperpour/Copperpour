use super::*;
use serde_json::json;

#[test]
fn miss_on_unknown_key() {
    let cache = QueryCache::new(std::time::Duration::from_secs(60));
    assert!(cache.get("nope").is_none());
}

#[test]
fn put_then_get_roundtrips() {
    let cache = QueryCache::new(std::time::Duration::from_secs(60));
    cache.put("key".to_string(), json!({ "count": 3 }));
    assert_eq!(cache.get("key"), Some(json!({ "count": 3 })));
}

#[test]
fn entry_expires_after_ttl() {
    let cache = QueryCache::new(std::time::Duration::from_millis(10));
    cache.put("key".to_string(), json!("value"));
    assert_eq!(cache.get("key"), Some(json!("value")));
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(cache.get("key").is_none());
}

#[test]
fn put_overwrites_existing_entry() {
    let cache = QueryCache::new(std::time::Duration::from_secs(60));
    cache.put("key".to_string(), json!("first"));
    cache.put("key".to_string(), json!("second"));
    assert_eq!(cache.get("key"), Some(json!("second")));
}
