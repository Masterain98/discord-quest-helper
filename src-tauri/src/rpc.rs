pub use discord_sdk as ds;

/// Application identifier for "Andy's Test App" used in the Discord SDK's
/// examples.
pub struct Client {
    pub discord: ds::Discord,
    #[allow(dead_code)]
    pub wheel: ds::wheel::Wheel,
    #[allow(dead_code)]
    pub user: ds::user::User,
}

pub async fn make_client(
    app_id: ds::AppId,
    subs: ds::Subscriptions,
    cancellation: &mut tokio::sync::watch::Receiver<u64>,
) -> Result<Option<Client>, String> {
    println!("Creating Discord client with app ID: {}", app_id);
    let (wheel, handler) = ds::wheel::Wheel::new(Box::new(|err| {
        println!("Error: {:?}", err);
    }));

    let mut user = wheel.user();

    let discord = ds::Discord::new(ds::DiscordApp::PlainId(app_id), subs, Box::new(handler))
        .map_err(|err| format!("Could not create Discord RPC client: {err}"))?;
    let ready = tokio::select! {
        biased;
        _ = cancellation.changed() => Ok(None),
        result = tokio::time::timeout(std::time::Duration::from_secs(8), user.0.changed()) => {
            match result {
                Ok(Ok(())) => match &*user.0.borrow() {
                    ds::wheel::UserState::Connected(user) => Ok(Some(user.clone())),
                    ds::wheel::UserState::Disconnected(err) => Err(format!("Discord RPC disconnected: {err}")),
                },
                _ => Err("Discord RPC did not connect".into()),
            }
        }
    };
    let user = match ready {
        Ok(Some(user)) => user,
        result => {
            discord.disconnect().await;
            return result.map(|_| None);
        }
    };

    println!("connected to Discord, local user is {:#?}", user);

    Ok(Some(Client {
        discord,
        wheel,
        user,
    }))
}
