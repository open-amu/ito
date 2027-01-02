# Glossary: network policy, sources, trackers and discovery

See [naming.md](../naming.md) for the rules. "Not" lists what must not be confused.

## Policy and sessions

| Chinese | Code | Meaning | Not |
|---|---|---|---|
| 网络策略、网络策略版本 | `NetworkPolicy`, `NetworkVersion` | Profile-wide policy within one store epoch, closed at first. The version also covers changed conditions | Leaves task intent and revisions alone |
| 网络设置、网络预算、网络条件 | `NetworkSettings`, `NetworkLimits`, `NetworkConditions` | Allowed capabilities, a finite connection total and an optional positive rate per direction. Conditions can only narrow them | Zero never means unlimited |
| 不限速 | `NetworkLimits::download`, `NetworkLimits::upload` | An absent profile rate leaves that direction unlimited. Task ceilings still apply | A closed network has no budget |
| 原始文件布局 | `Members`, `site_only`, `ITO_LT_FILE_PAGE`, `ENVELOPE_TOKENS` | Keep private classification and hidden link slots across native priority pages | Never turn a link into a file |
| 舍弃的来源 | `SourceList::discarded` | Count sources omitted from the retained list | No permission to use a rejected destination |
| 空闲句柄 | `free_handles` | Free descriptor slots below the soft limit at open. Count at most demand within the first 8,192 slots | No reservation or equivalent ceiling on Windows |
| 文件占用、可分配的连接数 | `pinned_payloads`, `connection_capacity` | Count open and pending pins including readers and replacement groups before dividing the remaining headroom | Neither a lease nor an OS reservation |
| 句柄限额 | `NetworkLimits::handle_limit`, `with_handle_limit` | A smaller usable connection total to preserve file and host headroom | Cannot grant a socket |
| 请求的连接总数 | `requested_connections` | Host total before the handle ceiling. `connections` returns the usable count | No increase on replay |
| 默认连接数 | `NetworkLimits::DEFAULT_CONNECTIONS`, `TaskLimits::DEFAULT_CONNECTIONS` | Profile total and ceiling for a task without an explicit count | Separate from the native maximum |
| 网络预算份数 | `budget_shares`, `configure_shared` | Versioned divisor of the connection and transfer limits before applying each session ceiling | Physical authority still requires confirmation |
| 会话网络份额 | `NetworkShares`, `budget_shares` | One candidate per eligible binding, combined before changing the managed divisor | A pending withdrawal remains charged |
| 单个任务的上限 | `TaskLimits` | Optional positive ceilings on connections and on payload bytes per second in each direction. Missing rates inherit the share and a missing peer count uses the task default | Cannot enlarge or enable the profile budget |
| 任务传输设置 | `TransferSettings`, `NetworkAction::transfer` | Task ceilings, preferred file positions and the earliest control version eligible for a continuous transfer | Never grants a route or selects another file |
| 对端预算 | `uses_peer_budget`, `supports_route` | A listener or a transport with a peer source can consume the profile budget | The activation transaction checks the aggregate |
| 网络能力、网络能力集 | `NetworkCapability`, `NetworkCapabilities` | A behaviour and its canonical set with fixed durable bits | Compiled in is not authorized |
| 来源属性、网络约束、有效网络能力、拒绝原因 | `SourcePrivacy`, `NetworkContext`, `EffectiveNetwork`, `NetworkDenial`, `TaskStatus.network` | Intersection for one task and environment, with reasons per capability | Actual effect needs a session readback |
| 网络策略提交、网络策略入口 | `NetworkPlan`, `NetworkStore`, `Network` | One change checked against the full policy and store history | Does not borrow task write authority |
| 确认联网条件 | `ManagedProfile::configure_network` | Serialize the policy read, commit and cache update for this open profile | A session tries this mutex without waiting when updating budget membership. Release it before calling the driver |
| 网络策略快照、执行网络评估 | `NetworkSnapshot`, `NetworkAssessment` | Bound to history and policy, or to one execution and revision | Neither is a send right |
| 单会话连接上限 | `NetworkLimits::MAX_SESSION_CONNECTIONS` | Connections one transfer session may use under its measured ceiling | The profile total is separate |
| 网络下发、网络序号、网络记录 | `NetworkAction`, `NetworkSequence`, `NetworkRecord` | Absolute setting for a binding, sent in order: awaiting readback, verified, or proof lost | Changed sources need a new sequence too |
| 网络下发阶段 | `NetworkStage` | A preparation installs the safe overlap only. An activation cites a published preparation | Separate from having a readback |
| 历史网络准备、历史网络激活 | `HistoricalPreparation`, `HistoricalActivation`, `NetworkPolicy::evaluate_historical` | Preserve an earlier listener requirement, connection or physical rate ceiling for inspection | Never confirm or widen a historical send |
| IPv6 下发历史 | `Cutover::prior` | Classify historical authorizations by store epoch and sequence before applying current listener and grant rules | Across bindings and restored epochs |
| 网络回读、网络核实阶段 | `NetworkReadback`, `NetworkPhase` | Links the action, physical resources and the current result | A sent reply does not prove effect |
| 网络会话端口、网络会话计划 | `NetworkDriver`, `NetworkSessionStore`, `SessionPlan` | The driver applies or inspects. The store checks the binding and send right against the full prior state | Not task control |
| 网络采样目标、网络查询结果 | `NetworkTarget`, `NetworkInspection` | Fix binding, control version and last sequence before sampling. Results separate unknown, contradiction, readback and a retired action | Unknown grants no resend |
| 网络会话快照 | `NetworkSessionSnapshot` | Policy, execution and barrier from one store snapshot | Never joined across transactions |
| 网络会话状态、网络屏障 | `NetworkStatus`, `SessionGuard` | Checks the record and every participating binding | No wider scope while another binding is unverified |
| 网络连接计数、下发进度 | `NetworkConnections`, `NetworkProgress` | Totals by protocol, family and origin, and the visible scope from all readbacks | Visible scope is not a send right |
| 网络等待原因 | `NetworkHold` | Why a verified-closed session is blocked locally and when to sample again | Differs from a policy denial, missing proof or an unavailable driver |
| 地址范围、地址规则 | `AddressScope`, `AddressRule` | Scope from one registry. Only IPv4-mapped addresses inherit IPv4 rules | A class is not a connection grant |
| 已连接的对端 | `ConnectedPeer`, `connected_peers` | Bounded on-demand sample of completed handshakes for the current transfer. Endpoint, client name, progress and payload rates | Never stored, logged or sent to a subscriber |
| 对端来源 | `PeerOrigin` | The one counted origin chosen from a candidate's valid evidence | WebSeed and inbound handshakes are separate |
| 公网候选对端 | `PublicCandidates`, `reoffer` | Up to the session ceiling of addresses and origins remembered by one verified public writer until its proxy changes or it retires | Separate from the native roster of one grant |
| 只连出的 IPv6 | `outbound_ipv6` | Direct TCP grant for IPv6 peers without a bound listener | No incoming socket, proxy permission or new source |
| 监听端口组 | `ListenerPorts`, `ProfileOptions::listening_port` | Stable base followed by one port per live writer slot | A reservation grants no transport |
| 监听状态 | `Listening`, `TaskStatus::listening` | The latest matching listener observation, including its bound port | Independent of public reachability |
| 映射状态 | `Mapping`, `Listening::Active` | Off, no eligible gateway, failed attempt or confirmed lease | The listener port is local |
| 映射暂缓 | `NetworkHold::MappingUnavailable` | A failed mapping on this endpoint after verified closure can drop just the mapping | Unconfirmed deletion inhibits reuse |
| 端口映射 | `NatPmp`, `MappingGrant`, `MappingStatus` | An authorized same-link gateway leases and deletes ports | A successful address query proves no lease |
| 监听设置 | `ListenerConfig`, `ListenerSlot`, `replace_listener` | One endpoint choice per verified closed route on a live writer | No port is opened by replacement |
| 本机网络观察 | `NetworkSurvey`, `InterfaceAddress`, `DefaultRoute`, `Interfaces`, `AddressList` | A bounded sample of assigned addresses, prefixes and default next hops by OS interface index | No address selection, bind authority or reachability proof |
| 对端地址族 | `PeerFamilies` | Endpoint families usable by this transfer, sharing one candidate budget | The tracker's own family does not decide the peers' |
| 公网准入 | public network access | Allow public BT transfer per platform, build and policy | Does not open remote management |
| 原生会话全关回读 | `network::closed_settings`, `network::verify_closed`, `network::verify_idle` | Verify real connections, listeners and settings before opening | A switch alone does not prove that nothing is in use |

## Sources and credentials

| Chinese | Code | Meaning | Not |
|---|---|---|---|
| 元信息 | `Metainfo`, `MetainfoBytes`, `MAX_METAINFO_BYTES` | Original encoded info and optional piece layers in a bounded envelope. Inner addresses never grant routing authority | Neither discovery endpoints nor a metadata supplement |
| 联网标识 | wire topic, `info_hash` | First outbound handshake, tracker and DHT identity. Use v1 when present, otherwise the first 20 bytes of v2 | Never proves content identity or file ownership |
| 内容标识 | `ContentId`, `content_id` | v1 info-hash, v2 info-hash or both for a hybrid torrent | Neither the digest of the envelope nor a host source ID |
| 元信息布局 | `MetainfoLayout` | Derive the layout and immutable bytes from one trusted extraction for a legacy task | No independent host-supplied file list |
| 元信息状态、补上元信息 | `MetainfoStatus`, `supply_metainfo`, `MetainfoUnconfirmed` | Distinguish a deliberate omission, an old task, admission and a later one-time supply | Supplying a matching layout does not prove the original content |
| 补上元信息的计划、前提 | `MetainfoPlan`, `MetainfoGuard` | Bind the original task, owner, root and supplied layout before filling a legacy record | No new command or change of intent |
| 元信息存储 | `MetainfoStore`, `load_metainfo` | Admission and authorized retrieval of immutable metainfo by task | Released bytes cannot be reloaded |
| 初始发现来源、来源列表 | `SourceEntry`, `SourceList` | Trackers, web seeds or explicit peers given at admission, by position | `SourceId` is an authorized immutable content version |
| 来源用途、元信息受理 | `SourceAccess`, `MetainfoAdmission` | Only an authorized new batch can request a writable vault under exclusive admission | Retrying a receipt requires only the original replay key |
| 来源凭据端口、封存来源 | `SourceVault`, `SealedSources` | The host seals sources per task with profile keys | Grants no network capability |
| 元数据来源增补 | `MetadataInput`, `MetadataPlan`, `SealedMetadata`, `MetadataStore` | One later batch sealed against a verified layout | Changes neither admission nor network grants |
| 安卓应用上下文、系统信任 | `AndroidContext`, `AndroidTrust` | Application-scoped Android key store and certificate verifier | An activity cannot supply a process lifetime |
| 预留密钥版本、换密钥 | `KeyReservation`, `rotate_key` | Reserve a version, insert the encryption slot, then publish it for new sources | Never authorizes replacing replay or rewriting old ciphertext |
| 密钥库、密钥槽、加密密钥版本 | `KeyStore`, `KeySlot`, `KeyVersion` | Stable replay key and versioned encryption keys, stored apart | The version names a key, not a source or envelope format |

## Trackers and discovery

| Chinese | Code | Meaning | Not |
|---|---|---|---|
| 已保存的联网设置 | `network_policy` | Read a committed snapshot with version, requested and usable connection totals and optional rates | Does not confirm the connection for this open |
| 受管配置不支持的联网能力 | `ProfileError::UnsupportedNetwork` | Complete set of requested capabilities missing from this managed build | Neither a denial for one session nor an outage |
| 系统域名解析 | `Resolver`, system DNS | Resolve absolute names away from announcement workers. Check every answer before use | A system miss never proves a private site failed |
| 跟踪器、对等发现 | tracker, `tr`, DHT, PEX, `pex_peers`, LSD | Trackers give candidates. Distributed table, peer exchange and local discovery have separate policies | A candidate is not permission to connect |
| 跟踪器来源、跟踪器槽位 | `TrackerSources`, `TrackerSlot` | Sources numbered from 1 within the initial or metadata batch | Valid only in that task and batch |
| 私有种子的当前跟踪器 | `PrivateTracker`, `select_private_tracker`, `private_tracker_failed` | One authenticated slot per writer. A failed announcement permits withdrawal before a switch | A transport grant alone never authorizes a second site |
| 跟踪器信任配置不可用 | `ito_wintrust_sys::TrustUnavailable`, `TrackerError::TrustUnavailable`, `DiscoveryIssue::Trust`, `TaskAction::CheckTrust` | Check platform trust and reopen before retrying HTTPS | Neither a site failure nor a policy exclusion |
| 公告路径不可用 | `TrackerError::RouteUnavailable` | A local outage or an unconfirmed private timeout. Retry on the same route | No permission to replace a private site |
| 客户端满载 | `TrackerError::Busy` | Local announcement capacity is occupied. Retry on the same site | No evidence of tracker failure |
| 跟踪器写法 | `TrackerSpelling`, `tracker_site` | Effective port, ranges into the caller's original input and fixed request punctuation. The vault combines these with the protocol to group equivalent targets | No stored host, query or credential in the offsets |
| 公告间隔、站点标识 | `TrackerKey`, `TrackerTiming`, `tracker_timing` | Per-writer timing follows authenticated public initial trackers across ordinal changes. Other slots keep their batch and ordinal. Inspect the last definite result and wait without reserving a send | No key, URL, address or identifier in public diagnostics |
| 修改跟踪器、跟踪器域名 | `TrackerEdit`, `TrackerSite`, `TrackerBatch`, `TrackerStatus`, `edit_trackers`, `tracker_sites` | Add to a public initial batch, replace a slot or remove it at the observed version. The status call authenticates all sources before returning DNS names | Never disclose a literal address or credential, or repurpose a private site |
| 跟踪器协议 | `TrackerProtocol`, `TrackerProtocol::capability`, `Vault::tracker_sites` | Authenticated transport of each tracker slot in one batch | No permission to send |
| 公告目标、公告、公告结果 | `TrackerTarget`, `Announce`, `TrackerReply`, `AnnounceProgress` | Binding and slot pick the target. The host sees only progress and interval | Never returns an address, URL or remote message |
| 最短公告间隔、等待重新公告 | `TrackerReply::min_interval`, `AnnounceProgress::WaitingForInterval`, `Discovery::Waiting` | A replacement route with no peers must respect a delay before requesting fresh candidates | Neither a failed site nor an ordinary periodic deferral |
| 公告状态、公告失败 | `AnnounceStatus`, `DiscoveryIssue::Site` | The latest definite results by slot on this route contain failures and no success. Locked keys take precedence until authenticated again | A deferred or cancelled attempt proves neither success nor failure |
| 跟踪器客户端、跟踪器传输驱动 | `TrackerClient`, `TrackerDriver`, `TrackerIdentity` | The client announces as authorized. The driver supplies handshake identity and takes numeric candidates | No credentials on the native interface |
| 对等协议加密、跟踪器 TLS | peer protocol encryption, HTTPS tracker | Protect peer connections and tracker connections | Verified separately |
| 发现会话、发现端口 | `DiscoverySession`, `DiscoveryStatus::port` | DHT sessions per address family in one profile and driver instance, and their UDP ports | Hold no task files and no transfer slots |
| 查询许可、端口公告许可 | `DiscoveryGrant` | Lifetime of a client lookup or one explicit port advertisement per topic and family. Return it before losing the listener | A replacement never inherits a token or a late answer |
| 引导解析 | `BootstrapDns`, `DnsReply` | A complete family-checked system reply can serve both DHT families. Tracker destinations stay IPv4 | A custom resolver never falls back to the system |
| 共用发现服务 | `PublicDiscovery`, `DiscoveryConfig`, `discovery::service::Service`, `Permit`, `DhtStatus`, `dht_authorized` | One profile's bounded DHT workers, one per enabled family, held only while a grant needs them | Never connects a peer or owns a torrent |
| 引导探测 | `bootstrap::Probe`, `BootstrapRoute` | Resolve a bounded list and sample the local address once for a network generation | Address evidence expires independently of task authority |
| 引导节点、出站过滤 | `bootstrap::Bootstrap`, `dht_bootstrap`, bootstrap node, egress filter | First DHT contacts, and the address check before every send | An empty bootstrap list is not an egress limit |
| 传输会话、传输端口 | transfer session, `Announce::port` | The managed torrent session of an active task and its verified listen port | Not the discovery port |
| 环回种源、传输授权 | `LoopbackPeer`, `start_transfer` | Start a confirmed selection with an explicit loopback seed or an authorized tracked route | A magnet cannot authorize addresses or files |
| 受控环回群组、群组观测 | `LoopbackSwarm`, `SwarmStatus` | Host-authorized local peers with their own rates and observed connections | Never addresses or trackers named by a magnet |
| 接收背压 | `disk::Receive`, `DownloadPressure` | Stop accepting more network data when the disk work queue needs to drain. Resume on returned credit | A connection is not a disk reservation |
| 受控多对等网络 | controlled swarm | One BT swarm whose seeds, peers and routes the test controls | Not multi-node scheduling |
| 模拟广域网、公网冒烟 | WAN emulation, public network smoke test | Link conditions in an isolated network, or observation of real public connections | Reported separately |
| 按来源撤回候选地址 | `discard_candidates`, `PeerOrigin` | Remove one origin's dial rights and retries, keeping live connections and independently supplied addresses | Does not grant an additional route or disconnect current peers |
