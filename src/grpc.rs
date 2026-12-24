use std::net::TcpListener;

use tokio_stream::wrappers::TcpListenerStream;
use tonic::{Request, Response, Status};

use crate::protobuf::{
    self,
    agent_server::{Agent, AgentServer},
    ActRequest, ActResponse, AgentMessage,
};

struct AgentService;

#[tonic::async_trait]
impl Agent for AgentService {
    async fn decide(&self, request: Request<ActRequest>) -> Result<Response<ActResponse>, Status> {
        let act = protobuf::decode_act(request.into_inner())
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let command = crate::policy::choose(&act)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        Ok(Response::new(protobuf::act_response(command)))
    }

    async fn notify(&self, request: Request<AgentMessage>) -> Result<Response<()>, Status> {
        let text = crate::protocol::validate_message(request.into_inner().text)
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        tracing::info!(%text, "message");
        Ok(Response::new(()))
    }
}

pub fn serve(listener: TcpListener) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let listener = tokio::net::TcpListener::from_std(listener)?;
            tonic::transport::Server::builder()
                .add_service(
                    AgentServer::new(AgentService).max_decoding_message_size(8 * 1024 * 1024),
                )
                .serve_with_incoming(TcpListenerStream::new(listener))
                .await
                .map_err(std::io::Error::other)
        })
}
