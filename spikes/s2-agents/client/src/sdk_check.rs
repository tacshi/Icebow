//! The same first exchange with the official Rust SDK, to see that it does what the hand-written
//! probe does: start the agent, initialize, open a session, run one prompt.
//!
//!     sdk-check "<agent command>"

use std::str::FromStr;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    ContentBlock, InitializeRequest, NewSessionRequest, PromptRequest, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, SessionNotification, TextContent,
};
use agent_client_protocol::{AcpAgent, Agent};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let command = std::env::args()
        .nth(1)
        .ok_or("usage: sdk-check \"<agent command>\"")?;
    let agent = AcpAgent::from_str(&command)?;
    agent_client_protocol::Client
        .v1()
        .on_receive_notification(
            async move |_update: SessionNotification, _cx| Ok(()),
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            // The check asks for nothing that needs permission; refuse anything that does.
            async move |_request: RequestPermissionRequest, responder, _connection| {
                responder.respond(RequestPermissionResponse::new(
                    RequestPermissionOutcome::Cancelled,
                ))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, |connection: ConnectionTo<Agent>| async move {
            let init = connection
                .send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            println!(
                "sdk: initialized {:?}",
                init.agent_info.map(|info| info.name)
            );
            let session = connection
                .send_request(NewSessionRequest::new(
                    std::env::current_dir().unwrap_or_default(),
                ))
                .block_task()
                .await?;
            println!("sdk: session opened");
            let done = connection
                .send_request(PromptRequest::new(
                    session.session_id,
                    vec![ContentBlock::Text(TextContent::new(
                        "Reply with the single word ready. Use no tools.",
                    ))],
                ))
                .block_task()
                .await?;
            println!("sdk: prompt finished: {:?}", done.stop_reason);
            Ok(())
        })
        .await?;
    Ok(())
}
