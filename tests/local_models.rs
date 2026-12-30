//! Answers for this computer's models until told to stop, against a real server:
//!
//!   STROBES_TEST_PROFILE=local STROBES_TEST_MODEL=gemma4:latest STROBES_TEST_HOLD=120 \
//!   cargo test --test local_models -- --ignored --nocapture

use strobes_core::{api::ApiClient, config::Config, local_models};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a server and a model"]
async fn serve() {
    let (Ok(profile), Ok(model)) = (std::env::var("STROBES_TEST_PROFILE"), std::env::var("STROBES_TEST_MODEL")) else { return };
    let profile = Config::load().profile_for(&profile);
    if let Ok(home) = std::env::var("STROBES_TEST_HOME") {
        std::env::set_var("STROBES_AI_HOME", home);
    }
    println!("{:?}", local_models::find().await);
    let api = ApiClient::new(profile.clone()).unwrap();
    let id = local_models::pick(&api, &model).await.unwrap();
    assert_eq!(local_models::pick(&api, &model).await.unwrap(), id);
    println!("ID {} with {}", id.id, id.context);
    let _serving = local_models::Serving::start(profile);
    let hold = std::env::var("STROBES_TEST_HOLD").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
    tokio::time::sleep(std::time::Duration::from_secs(hold)).await;
}
