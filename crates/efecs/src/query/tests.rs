use super::*;

#[test]
fn access_order() {
    assert!(Access::Write > Access::Read);
    assert!(Access::Read > Access::Iterate);
    assert!(Some(Access::Iterate) > None);
}
