use crate::common::socket_mark::SocketMark;
use std::sync::Arc;

use tracing::debug;

use crate::{
    app::{dispatcher::Dispatcher, dns::resolver::Resolver, net::OutboundInterface},
    session::{Network, Session, Type},
};

pub(crate) async fn handle_inbound_stream(
    stream: watfaq_netstack::TcpStream,
    dispatcher: Arc<Dispatcher>,
    resolver: Resolver,
    interface: Option<OutboundInterface>,
    so_mark: Option<SocketMark>,
) {
    let sess = Session {
        network: Network::Tcp,
        typ: Type::Tun,
        source: stream.local_addr(),
        destination: stream.remote_addr().into(),
        iface: interface.inspect(|x| {
            debug!(
                "selecting outbound interface: {:?} for tun TCP connection",
                x
            );
        }),
        so_mark,
        ..Default::default()
    };

    debug!("new tun TCP session assigned: {}", sess);
    dispatcher
        .dispatch_stream_with::<watfaq_netstack::TcpStream>(
            sess, stream, None, &resolver,
        )
        .await;
}
