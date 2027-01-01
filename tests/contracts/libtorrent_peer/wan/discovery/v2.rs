//! Three fresh managed profiles, each with just one source for the same
//! pure v2 download. Each source has to supply the only reachable seed.

use super::managed::{create, router};
use crate::wan::{
    ManagedDir, Peer, Station, isolated,
    managed::{WAIT, add, client, file, outbound, ready},
    peer, poll, slots,
    tls::Dns,
};
use ito_ports::sources::ContentId;
use ito_profile::{
    Activity, NetworkCapability, NetworkCapability::*, NetworkConditions, NetworkLimits,
    NetworkSettings, ReadStatus, ShutdownState,
};
use std::{
    net::UdpSocket,
    sync::{Arc, atomic::Ordering},
};

#[test]
fn isolated_wan_pure_v2_uses_one_topic_at_trackers_dht_and_first_handshake() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let _slot = slots::Slot::acquire();
    for source in [UdpTracker, HttpTracker, Dht] {
        download(source);
    }
    eprintln!("ITO_LINK v2_discovery=passed");
}

fn download(source: NetworkCapability) {
    let topic = HASH[..20].try_into().expect("v2 wire topic");
    let (release, requested, seed) = Peer::topic_seed(topic);
    let station = match source {
        UdpTracker => Some(Station::udp_topic(&seed, topic)),
        HttpTracker => Some(Station::http_topic(&seed, topic)),
        Dht => None,
        _ => unreachable!("three isolated sources"),
    };
    let bytes = metadata(station.as_ref());
    let (info, _) = ito_libtorrent::sources::Metainfo::extract(&bytes).expect("pure v2");
    assert_eq!(info.metainfo_bytes().content_id(), ContentId::V2(*HASH));

    let router = router();
    let before = outbound();
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let dns = Arc::new(Dns::default());
    let host = create(&db, &root, &router, &dns);
    let app = client(&host);
    let added = add(&app, &bytes);
    ready(&app, added);
    assert_eq!(outbound(), before);
    let settings = NetworkSettings::new(
        [OutboundTcp, source].into(),
        NetworkLimits::new(Some(16), Some(2_000_000), Some(1_000_000)).expect("rates"),
    )
    .expect("one source");
    host.configure_network(settings, NetworkConditions::default())
        .expect("confirm");
    let origin = (source == Dht).then(|| {
        let origin = router.respond(None);
        assert_eq!(router.respond_for(Some(&seed), &topic), origin);
        origin
    });
    // The seed accepts just one connection and checks the first handshake
    // against the fixed topic before allowing any block request.
    requested.recv_timeout(WAIT).expect("first v2 request");
    if let Some(station) = station {
        station.check(&seed);
    }
    release.send(()).expect("send verified pieces");
    poll("verified v2 completion", || {
        let view = app.task_view(added.task).expect("task");
        assert_eq!(view.record.control_version, added.control_version);
        (view.record.completion()?.all_verified() && view.status.activity == Activity::Idle)
            .then_some(())
    });
    let reader = app.open_reader(added.task, file(), WAIT).expect("complete");
    let expected = peer::payload();
    let mut bytes = vec![0; expected.len()];
    assert_eq!(reader.read_at(0, &mut bytes, WAIT), Ok(ReadStatus::Ready));
    assert_eq!(bytes, expected);
    reader.cancel();
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(seed.finish(), expected.len());
    assert_eq!(dns.0.load(Ordering::Acquire), 0);
    if let Some(origin) = origin {
        let _closed = UdpSocket::bind(origin).expect("last DHT socket closed");
    }
}

// Independent SHA-256 vector. LAYER holds the hashes of sixteen 16 KiB
// blocks of repeated A through P. ROOT is four rounds of pairwise hashing.
// HASH covers only the literal info dictionary including ROOT.
const HASH: &[u8; 32] = b"\x6c\xcb\x32\xf5\xa0\x41\x01\xf8\x8f\xb3\xfc\x6d\x0e\xb9\x4c\x3a\
                          \x4d\x3b\x35\xe2\x6e\xb7\x29\x94\x8a\x12\x76\x38\xf8\xb0\x12\x2f";
const ROOT: &[u8; 32] = b"\x8b\xad\x90\x43\xa9\x00\x63\x70\x75\xa5\x5c\x52\x1f\xaf\xc5\xf8\
                          \xb4\x03\x15\x24\x3a\xf2\x53\x09\x93\x25\x49\xa4\x7a\x6c\xac\x3a";
const LAYER: &[u8; 512] = b"\x1b\xd4\xdb\x45\x0a\xbc\x89\x14\xc2\xfa\xc7\x21\xca\xce\x27\x04\
                            \xff\x4c\x16\x02\x8e\x6d\x07\x29\x31\x54\xda\xd2\x89\x83\x56\x94\
                            \xdb\x03\x47\x4b\x1b\x90\x65\x7f\x9f\xe7\x42\xb4\xee\xd7\x75\xe8\
                            \xb9\x00\x01\x96\xbf\x26\x2d\x1b\xd8\x52\x1f\x8f\x7f\x3e\xdd\x3f\
                            \xb4\x2f\x02\xfe\x1b\x69\x0a\x8f\xa6\xe2\x66\xaf\x59\xe2\x12\x45\
                            \x6f\x10\x85\xc0\x99\x02\xcc\xee\x29\x57\x2b\xf9\x38\xff\x34\x64\
                            \x16\x4f\x68\x40\xc9\xce\x0a\x9a\x0d\x67\xbf\xb1\x3b\x87\xff\x49\
                            \x77\x5b\xb3\x18\xa3\xfd\x6e\xbe\x27\x7b\xd3\x81\x66\x8e\x99\xc7\
                            \x0b\xcb\xd2\x43\x5e\x7d\x57\x7a\x26\x4f\x93\xc2\x23\x40\x7b\x90\
                            \x71\x74\x23\xc7\x3e\xb7\x9a\x0f\xe1\xc0\x82\x46\x32\x19\x03\x90\
                            \x47\xd3\x0d\x40\x78\x84\x9f\x62\x04\x2c\xe5\xa0\xe8\x73\xcd\x00\
                            \xcf\xda\xec\xce\x1b\x84\x04\x70\x85\x80\xba\xfb\x42\xed\xf7\xe5\
                            \x0a\x17\x5f\xb6\xe4\xd9\x03\x5f\x92\x6a\x18\x08\x73\xcd\x60\xbb\
                            \x3b\xfb\xfe\xb1\x85\x52\x13\x28\x7e\x54\x1d\x84\x79\x78\x51\xa3\
                            \xcf\x22\xd2\x5b\x4d\x93\xf1\x75\x09\x93\x1f\x2a\x85\xe0\xff\x01\
                            \x56\xde\x92\x9e\xe6\x53\xcb\xf4\xcf\x1b\xd5\x65\xa8\xb5\x08\x16\
                            \xc6\xcc\xef\x55\x91\xce\x73\x48\x94\x4d\xde\x46\x92\x0b\x6b\x7a\
                            \x72\xbd\x04\xd9\xcb\x8e\xa8\x35\x00\x75\x73\xd5\x49\x1e\x79\x30\
                            \x79\xff\xcc\x5e\x33\x38\x86\x21\xef\x43\xb6\x23\xf2\xaf\x3c\x58\
                            \xf0\xa2\x36\x85\xf1\xa0\x34\x2d\x20\xc2\x57\xc9\xd8\x3a\xa6\x51\
                            \x02\x30\x40\x17\x16\xba\x3c\xf2\x54\xd9\xd2\xa4\xb5\x3e\xe9\x1a\
                            \x10\x63\xbb\xcd\x7f\xc5\x0d\x1a\xaa\x29\x41\xe4\x53\xb2\x42\x67\
                            \x32\x59\x99\x3d\x4a\x30\xa7\xa4\x5c\xb1\x3c\x1f\x9b\x60\xd5\x0a\
                            \x06\x33\x0b\x2f\xfd\x85\x55\x3f\xee\xe5\xeb\xb6\x48\x87\x2e\xf8\
                            \x6d\xbb\xbb\x10\x15\xfc\x8e\xe3\xbf\xc9\x22\x6c\xed\xfe\x24\xe5\
                            \xdb\xf4\xa6\xe8\x74\x10\x06\xd6\x3d\x8d\x14\x80\x9b\x48\xb1\x02\
                            \x13\x17\x28\x31\xd0\xa4\xbd\xb5\x4a\x80\xdd\xb5\x20\x46\xf7\x75\
                            \xad\x2f\xe6\x79\xd3\xff\x90\x0c\xc9\xbd\xed\xae\x77\xfd\x27\xe0\
                            \x2f\x43\xdc\x34\xf3\x0e\xcd\x72\x69\xa4\x17\x3d\x2e\x9e\xfa\xac\
                            \x85\x81\x3a\x99\xbb\xac\x24\x4d\x8d\x30\x43\x8d\x8a\xad\x22\x31\
                            \xbf\xc7\xd6\x7b\x17\x6c\x79\x25\xe0\x1b\x82\x18\x76\x19\xd9\x17\
                            \xe6\x65\xfc\x59\xee\xb8\x2e\xf9\x66\x54\xf8\x5c\x5c\x24\x28\x8d";

fn metadata(station: Option<&Station>) -> Vec<u8> {
    let mut bytes = b"d".to_vec();
    if let Some(station) = station {
        let url = &station.url;
        bytes.extend(format!("8:announce{}:{url}", url.len()).as_bytes());
    }
    bytes.extend(b"4:infod9:file treed1:xd0:d6:lengthi262144e11:pieces root32:");
    bytes.extend(ROOT);
    bytes.extend(b"eee12:meta versioni2e4:name1:x12:piece lengthi16384ee12:piece layersd32:");
    bytes.extend(ROOT);
    bytes.extend(b"512:");
    bytes.extend(LAYER);
    bytes.extend(b"ee");
    bytes
}
