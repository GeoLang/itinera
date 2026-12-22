use itinera_graph::{Graph, SpeedProfile};
use itinera_server::{AppState, router};

fn refusal(secret: &str) -> Option<String> {
    // ITINERA_JWT_SECRET is process-wide and this binary has one test
    unsafe { std::env::set_var("ITINERA_JWT_SECRET", secret) };
    std::panic::catch_unwind(|| {
        router(AppState::new(
            Graph::build(Vec::new(), Vec::new()),
            SpeedProfile::car(),
        ))
    })
    .err()
    .map(|panic| *panic.downcast::<String>().unwrap())
}

#[test]
fn a_blank_or_short_secret_refuses_to_build_the_router() {
    for blank in ["", " ".repeat(32).as_str()] {
        assert_eq!(
            refusal(blank).as_deref(),
            Some("ITINERA_JWT_SECRET is empty or only whitespace")
        );
    }
    assert_eq!(
        refusal(&"s".repeat(31)).as_deref(),
        Some("ITINERA_JWT_SECRET is 31 bytes, need at least 32")
    );
    assert_eq!(refusal(&"s".repeat(32)), None);
}
