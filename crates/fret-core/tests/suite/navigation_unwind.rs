use fret_core::{
    DraftRevision, InvalidRoutePolicy, LeaveGuard, NavigationIntent, NavigationStack, RouteValidity,
};
use std::panic::{AssertUnwindSafe, catch_unwind};

#[test]
fn resolver_and_fallback_panics_leave_history_and_pending_untouched() {
    let mut stack = NavigationStack::new(1);
    stack.navigate(NavigationIntent::Push(2));
    stack.navigate(NavigationIntent::Push(3));
    stack.set_current_leave_guard_with_revision(LeaveGuard::dirty("draft"), DraftRevision::new(1));
    stack.navigate(NavigationIntent::Pop);
    let token = stack.pending().unwrap().token();
    for panic_in_resolver in [true, false] {
        assert!(
            catch_unwind(AssertUnwindSafe(|| stack.reconcile_routes(
                |&r| {
                    assert!(!panic_in_resolver || r != 2);
                    RouteValidity::Invalid
                },
                InvalidRoutePolicy::default(),
                || panic!("fallback")
            )))
            .is_err()
        );
        assert_eq!(stack.entries().len(), 3);
        assert_eq!(*stack.current().route(), 3);
        assert_eq!(stack.pending().unwrap().token(), token);
    }
}

#[test]
fn retired_route_panics_only_after_pop_installs_valid_cursor() {
    struct Route(bool);
    impl Drop for Route {
        fn drop(&mut self) {
            assert!(!self.0, "retired");
        }
    }
    let mut stack = NavigationStack::new(Route(false));
    stack.navigate(NavigationIntent::Push(Route(true)));
    assert!(catch_unwind(AssertUnwindSafe(|| stack.navigate(NavigationIntent::Pop))).is_err());
    assert_eq!(stack.cursor(), 0);
    assert!(!stack.current().route().0);
    assert_eq!(stack.entries().len(), 1);
}
