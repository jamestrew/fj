#[path = "support/pat_profiles.rs"]
pub mod profile_support;
#[path = "support/account_override.rs"]
pub mod support;
use profile_support::{call, login, server};
use wiremock::MockServer;

#[tokio::test]
async fn a_profiled_host_refuses_the_fj_git_helper_for_good() {
    let (first, second) = (MockServer::start().await, MockServer::start().await);
    let dir = support::config(&first, &second);
    let d = dir.path();
    server(&first, "tok-a", "qa-a").await;
    login(d, "first.example", "qa-a", "tok-a").await;
    let get = call(
        d,
        &["auth", "git-credential", "--host", "first.example", "get"],
    )
    .await;
    assert!(!get.status.success());
    // `quit=1` stops git from trying a later helper after this refusal.
    assert_eq!(String::from_utf8_lossy(&get.stdout), "quit=1\n");
    let text = String::from_utf8_lossy(&get.stderr);
    assert!(
        text.contains("--unset-all credential.https://first.example.helper"),
        "{text}"
    );
    assert!(!text.contains("tok-a"), "{text}");
    // Any other failure of a `get` is final too, never "no answer".
    let unknown = call(
        d,
        &["auth", "git-credential", "--host", "unknown.example", "get"],
    )
    .await;
    assert!(!unknown.status.success());
    assert_eq!(String::from_utf8_lossy(&unknown.stdout), "quit=1\n");
    for op in ["store", "erase"] {
        let out = call(
            d,
            &["auth", "git-credential", "--host", "first.example", op],
        )
        .await;
        assert!(!out.status.success());
        assert!(out.stdout.is_empty(), "{op}");
    }
}
