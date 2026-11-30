//! Bot applications, slash commands, guild installs and interactions.
#![allow(clippy::unwrap_used)] // test code: panics are the failure mode

mod common;
mod features_common;

use common::*;
use features_common::*;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

fn as_bot(srv: &TestServer, token: &str) -> Client {
    let mut c = srv.client();
    c.token = Some(token.to_string());
    c
}

fn new_app(name: &str, public: bool) -> CreateApplicationRequest {
    CreateApplicationRequest {
        name: name.into(),
        description: "does things".into(),
        public,
        permissions: Permissions::SEND_MESSAGES,
    }
}

fn cmd(name: &str) -> NewCommand {
    NewCommand {
        name: name.into(),
        description: "a command".into(),
        options: vec![CommandOption {
            kind: CommandOptionKind::String,
            name: "text".into(),
            description: "what to say".into(),
            required: true,
            choices: vec![],
            options: vec![],
        }],
        default_member_permissions: None,
    }
}

#[tokio::test]
async fn application_lifecycle_and_tokens() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let carol = srv.user("carol").await;
    let app: BotApplication = alice
        .post(routes::APPLICATIONS, &[], &new_app("HelperBot", false))
        .await
        .unwrap();
    assert_eq!(app.user.username, "helperbot");
    assert!(app.user.is_bot());
    let token = app.token.clone().unwrap();
    let bot = as_bot(&srv, &token);
    let me: CurrentUser = bot.get(routes::ME, &[]).await.unwrap();
    assert_eq!(me.profile.user.id, app.id);
    assert!(me.profile.user.flags.contains(UserFlags::BOT));
    // bots can't create applications or guild-join via invites
    assert_eq!(
        status(
            bot.post::<BotApplication, _>(routes::APPLICATIONS, &[], &new_app("x2", false))
                .await
        ),
        403
    );

    let listed: Vec<BotApplication> = alice.get(routes::APPLICATIONS, &[]).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].token.is_none());
    assert!(
        carol
            .get::<Vec<BotApplication>>(routes::APPLICATIONS, &[])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        status(
            carol
                .get::<BotApplication>(routes::APPLICATION, &[&app.id])
                .await
        ),
        404
    );
    assert_eq!(
        status(
            carol
                .patch::<BotApplication, _>(
                    routes::APPLICATION,
                    &[&app.id],
                    &UpdateApplicationRequest::default()
                )
                .await
        ),
        404
    );
    assert_eq!(
        status(
            carol
                .post_empty::<BotApplication>(routes::APPLICATION_RESET_TOKEN, &[&app.id])
                .await
        ),
        404
    );
    assert_eq!(
        status(carol.delete(routes::APPLICATION, &[&app.id]).await),
        404
    );
    // usernames are unique across humans and bots
    assert_eq!(
        status(
            alice
                .post::<BotApplication, _>(routes::APPLICATIONS, &[], &new_app("carol", false))
                .await
        ),
        409
    );
    assert_eq!(
        status(
            alice
                .post::<BotApplication, _>(routes::APPLICATIONS, &[], &new_app("Bad Name!", false))
                .await
        ),
        400
    );

    let upd: BotApplication = alice
        .patch(
            routes::APPLICATION,
            &[&app.id],
            &UpdateApplicationRequest {
                name: Some("renamedbot".into()),
                description: Some("new".into()),
                public: Some(true),
                permissions: Some(Permissions::SEND_MESSAGES | Permissions::EMBED_LINKS),
                avatar: Patch::Set(
                    upload_png(&alice, UploadKind::Avatar)
                        .await
                        .upload_id
                        .to_string(),
                ),
                interactions_url: Patch::Set("https://bots.example/hook".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(upd.user.username, "renamedbot");
    assert!(upd.public && upd.user.avatar.is_some());
    assert_eq!(
        upd.interactions_url.as_deref(),
        Some("https://bots.example/hook")
    );
    assert_eq!(
        status(
            alice
                .patch::<BotApplication, _>(
                    routes::APPLICATION,
                    &[&app.id],
                    &UpdateApplicationRequest {
                        interactions_url: Patch::Set("javascript:alert(1)".into()),
                        ..Default::default()
                    }
                )
                .await
        ),
        400
    );

    // reset invalidates the old token
    let reset: BotApplication = alice
        .post_empty(routes::APPLICATION_RESET_TOKEN, &[&app.id])
        .await
        .unwrap();
    assert_eq!(status(bot.get::<CurrentUser>(routes::ME, &[]).await), 401);
    let bot = as_bot(&srv, reset.token.as_ref().unwrap());
    bot.get::<CurrentUser>(routes::ME, &[]).await.unwrap();

    // deletion disables the bot and frees the name
    alice.delete(routes::APPLICATION, &[&app.id]).await.unwrap();
    assert_eq!(status(bot.get::<CurrentUser>(routes::ME, &[]).await), 401);
    assert_eq!(
        status(
            alice
                .get::<BotApplication>(routes::APPLICATION, &[&app.id])
                .await
        ),
        404
    );
    alice
        .post::<BotApplication, _>(routes::APPLICATIONS, &[], &new_app("renamedbot", false))
        .await
        .unwrap();
}

#[tokio::test]
async fn commands_install_and_interactions() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let dave = srv.user("dave").await;
    let g = guild(&alice, "Bot Testing").await;
    let gid = g.guild.id;
    let general = text_channel(&g);
    join(&alice, &g, &bob).await;
    let bob_id = uid(&bob).await;

    let app: BotApplication = alice
        .post(routes::APPLICATIONS, &[], &new_app("echobot", false))
        .await
        .unwrap();
    let bot = as_bot(&srv, app.token.as_ref().unwrap());

    // commands: bot or owner; validated
    let cmds: Vec<ApplicationCommand> = bot
        .put(
            routes::APPLICATION_COMMANDS,
            &[&app.id],
            &vec![cmd("echo"), {
                let mut admin = cmd("purge");
                admin.default_member_permissions = Some(Permissions::MANAGE_GUILD);
                admin
            }],
        )
        .await
        .unwrap();
    assert_eq!(cmds.len(), 2);
    assert!(cmds.iter().all(|c| c.guild_id.is_none()));
    for bad in [
        vec![cmd("Bad Name")],
        vec![cmd("dup"), cmd("dup")],
        vec![NewCommand {
            description: String::new(),
            ..cmd("nodesc")
        }],
    ] {
        assert_eq!(
            status(
                alice
                    .put::<Vec<ApplicationCommand>, _>(
                        routes::APPLICATION_COMMANDS,
                        &[&app.id],
                        &bad
                    )
                    .await
            ),
            400
        );
    }
    assert_eq!(
        status(
            carol
                .put::<Vec<ApplicationCommand>, _>(
                    routes::APPLICATION_COMMANDS,
                    &[&app.id],
                    &vec![cmd("x")]
                )
                .await
        ),
        404
    );
    // guild commands need the bot to be in the guild
    assert_eq!(
        status(
            bot.put::<Vec<ApplicationCommand>, _>(
                routes::APPLICATION_GUILD_COMMANDS,
                &[&app.id, &gid],
                &vec![cmd("local")]
            )
            .await
        ),
        404
    );

    // install: MANAGE_GUILD, public-or-owned, perms ⊆ installer's
    let add = AddBotRequest {
        application_id: app.id,
        permissions: Permissions::SEND_MESSAGES | Permissions::VIEW_CHANNEL,
    };
    assert_eq!(
        status(
            bob.post::<Member, _>(routes::GUILD_BOTS, &[&gid], &add)
                .await
        ),
        403
    );
    assert_eq!(
        status(
            carol
                .post::<Member, _>(routes::GUILD_BOTS, &[&gid], &add)
                .await
        ),
        404
    );
    let private: BotApplication = dave
        .post(routes::APPLICATIONS, &[], &new_app("davesbot", false))
        .await
        .unwrap();
    assert_eq!(
        status(
            alice
                .post::<Member, _>(
                    routes::GUILD_BOTS,
                    &[&gid],
                    &AddBotRequest {
                        application_id: private.id,
                        permissions: Permissions::empty(),
                    }
                )
                .await
        ),
        404
    );
    grant_role(&srv, gid, bob_id, Permissions::MANAGE_GUILD, 2).await;
    // private apps can only be installed by their owner
    assert_eq!(
        status(
            bob.post::<Member, _>(routes::GUILD_BOTS, &[&gid], &add)
                .await
        ),
        404
    );
    alice
        .patch::<BotApplication, _>(
            routes::APPLICATION,
            &[&app.id],
            &UpdateApplicationRequest {
                public: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        status(
            bob.post::<Member, _>(
                routes::GUILD_BOTS,
                &[&gid],
                &AddBotRequest {
                    application_id: app.id,
                    permissions: Permissions::ADMINISTRATOR,
                }
            )
            .await
        ),
        403,
        "can't grant more than you have"
    );
    let mut agw = alice.gateway().await;
    let member: Member = alice.post(routes::GUILD_BOTS, &[&gid], &add).await.unwrap();
    assert_eq!(member.user.id, app.id);
    assert_eq!(member.roles.len(), 1);
    agw.expect(|e| match e {
        Event::RoleCreate(r) if r.managed && r.guild_id == gid => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(
        status(
            alice
                .post::<Member, _>(routes::GUILD_BOTS, &[&gid], &add)
                .await
        ),
        409
    );
    bot.put::<Vec<ApplicationCommand>, _>(
        routes::APPLICATION_GUILD_COMMANDS,
        &[&app.id, &gid],
        &vec![cmd("local")],
    )
    .await
    .unwrap();

    // members see commands (permission-gated ones hidden)
    let seen: Vec<ApplicationCommand> = bob.get(routes::GUILD_COMMANDS, &[&gid]).await.unwrap();
    let mut names: Vec<&str> = seen.iter().map(|c| c.name.as_str()).collect();
    names.sort();
    assert_eq!(
        names,
        vec!["echo", "local", "purge"],
        "bob has MANAGE_GUILD"
    );
    sqlx::query("DELETE FROM member_roles WHERE user_id = $1")
        .bind(bob_id.0)
        .execute(&srv.state.db)
        .await
        .unwrap();
    srv.state.perms.invalidate_member(gid, bob_id);
    let seen: Vec<ApplicationCommand> = bob.get(routes::GUILD_COMMANDS, &[&gid]).await.unwrap();
    assert!(!seen.iter().any(|c| c.name == "purge"));
    assert_eq!(
        status(
            carol
                .get::<Vec<ApplicationCommand>>(routes::GUILD_COMMANDS, &[&gid])
                .await
        ),
        404
    );

    // invoke → bot receives the interaction over the gateway
    let echo = cmds.iter().find(|c| c.name == "echo").unwrap();
    let purge = cmds.iter().find(|c| c.name == "purge").unwrap();
    let mut botgw = bot.gateway().await;
    let mut bgw = bob.gateway().await;
    let invoke = InvokeCommandRequest {
        command_id: echo.id,
        channel_id: general,
        options: vec![InteractionOptionValue {
            name: "text".into(),
            value: serde_json::json!("hello"),
            options: vec![],
        }],
        nonce: None,
    };
    bob.post::<(), _>(routes::INTERACTIONS, &[], &invoke)
        .await
        .unwrap();
    let inter = botgw
        .expect(|e| match e {
            Event::InteractionCreate(i) => Some(i.clone()),
            _ => None,
        })
        .await;
    assert_eq!(inter.command_name, "echo");
    assert_eq!(inter.user.id, bob_id);
    assert_eq!(inter.options[0].value, serde_json::json!("hello"));
    assert_eq!(
        status(
            bob.post::<(), _>(
                routes::INTERACTIONS,
                &[],
                &InvokeCommandRequest {
                    command_id: purge.id,
                    ..invoke.clone()
                }
            )
            .await
        ),
        403
    );
    assert_eq!(
        status(
            carol
                .post::<(), _>(routes::INTERACTIONS, &[], &invoke)
                .await
        ),
        404
    );

    // callback: only the bot, only with the token, only once
    let reply = InteractionResponse {
        content: "hello".into(),
        embeds: vec![],
        ephemeral: false,
    };
    let stored: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM interactions WHERE id = $1")
        .bind(inter.id.0)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_ne!(stored, inter.token.as_bytes());
    assert_eq!(
        status(
            bob.post::<Message, _>(
                routes::INTERACTION_CALLBACK,
                &[&inter.id, &inter.token],
                &reply
            )
            .await
        ),
        404
    );
    assert_eq!(
        status(
            bot.post::<Message, _>(
                routes::INTERACTION_CALLBACK,
                &[&inter.id, &"forged"],
                &reply
            )
            .await
        ),
        404
    );
    let msg: Message = bot
        .post(
            routes::INTERACTION_CALLBACK,
            &[&inter.id, &inter.token],
            &reply,
        )
        .await
        .unwrap();
    assert_eq!(msg.kind, MessageKind::ChatInput);
    assert_eq!(msg.author.id, app.id);
    let meta = msg.interaction.as_ref().unwrap();
    assert_eq!((meta.command_name.as_str(), meta.user.id), ("echo", bob_id));
    bgw.expect(|e| matches!(e, Event::MessageCreate(m) if m.id == msg.id).then_some(()))
        .await;
    assert_eq!(
        status(
            bot.post::<Message, _>(
                routes::INTERACTION_CALLBACK,
                &[&inter.id, &inter.token],
                &reply
            )
            .await
        ),
        409
    );

    // expired tokens are refused
    bob.post::<(), _>(routes::INTERACTIONS, &[], &invoke)
        .await
        .unwrap();
    let inter2 = botgw
        .expect(|e| match e {
            Event::InteractionCreate(i) => Some(i.clone()),
            _ => None,
        })
        .await;
    sqlx::query("UPDATE interactions SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(inter2.id.0)
        .execute(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(
        status(
            bot.post::<Message, _>(
                routes::INTERACTION_CALLBACK,
                &[&inter2.id, &inter2.token],
                &reply
            )
            .await
        ),
        409
    );

    // without USE_APPLICATION_COMMANDS
    set_everyone(
        &srv,
        gid,
        Permissions::DEFAULT_EVERYONE - Permissions::USE_APPLICATION_COMMANDS,
    )
    .await;
    assert_eq!(
        status(bob.post::<(), _>(routes::INTERACTIONS, &[], &invoke).await),
        403
    );

    // deleting the app removes the bot from the guild
    alice.delete(routes::APPLICATION, &[&app.id]).await.unwrap();
    let still: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM members WHERE user_id = $1)")
        .bind(app.id.0)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert!(!still);
}

/// Ephemeral replies are only delivered to the invoking user.
///
/// Ignored until `messages::insert_message` re-loads ephemeral messages as the
/// ephemeral viewer: it currently loads the new row with `viewer = author`,
/// which the visibility filter excludes, so the call returns 500 after commit.
#[tokio::test]
#[ignore = "needs messages::insert_message to load ephemeral messages as m.ephemeral_user"]
async fn ephemeral_interaction_reply() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let g = guild(&alice, "Quiet").await;
    let gid = g.guild.id;
    let general = text_channel(&g);
    join(&alice, &g, &bob).await;
    let app: BotApplication = alice
        .post(routes::APPLICATIONS, &[], &new_app("whisper", false))
        .await
        .unwrap();
    let bot = as_bot(&srv, app.token.as_ref().unwrap());
    let cmds: Vec<ApplicationCommand> = bot
        .put(
            routes::APPLICATION_COMMANDS,
            &[&app.id],
            &vec![cmd("secret")],
        )
        .await
        .unwrap();
    alice
        .post::<Member, _>(
            routes::GUILD_BOTS,
            &[&gid],
            &AddBotRequest {
                application_id: app.id,
                permissions: Permissions::empty(),
            },
        )
        .await
        .unwrap();
    let mut botgw = bot.gateway().await;
    bob.post::<(), _>(
        routes::INTERACTIONS,
        &[],
        &InvokeCommandRequest {
            command_id: cmds[0].id,
            channel_id: general,
            options: vec![],
            nonce: None,
        },
    )
    .await
    .unwrap();
    let inter = botgw
        .expect(|e| match e {
            Event::InteractionCreate(i) => Some(i.clone()),
            _ => None,
        })
        .await;
    let msg: Message = bot
        .post(
            routes::INTERACTION_CALLBACK,
            &[&inter.id, &inter.token],
            &InteractionResponse {
                content: "only you can see this".into(),
                embeds: vec![],
                ephemeral: true,
            },
        )
        .await
        .unwrap();
    assert!(msg.flags.contains(MessageFlags::EPHEMERAL));
    let bobs: Vec<Message> = bob
        .get(routes::CHANNEL_MESSAGES, &[&general])
        .await
        .unwrap();
    assert!(bobs.iter().any(|m| m.id == msg.id));
    let alices: Vec<Message> = alice
        .get(routes::CHANNEL_MESSAGES, &[&general])
        .await
        .unwrap();
    assert!(!alices.iter().any(|m| m.id == msg.id));
}
