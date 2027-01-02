---
name: rail-explorer
description: 使用 Rail Explorer Rust CLI 搜索 OSM 铁路、地铁、轻轨和单轨，按站点和坐标推算乘车行程，检查选轨与换乘并导出 KML、GPX、GeoJSON 或在线地图 PNG 预览。适用于铁路旅行轨迹补录、世界迷雾和铁路连通性检查。
---

# 铁路轨迹补录

## 准备数据

- 先确认 `rail --version` 为 0.4.1 或更高版本。安装或获取地区文件请读[安装指南](https://github.com/Sowevo/RailExplorer/blob/main/docs/agent-install.md)。无需 Docker。使用已安装程序的真实路径，避免调用旧 Python 版。
- 优先使用用户指定的数据库或目录，用 `rail info --db /path/to/rail.db` 核对地区和日期。用户没有指定路径时，按需传 `--region china` 或 `--region japan`。先用 `rail data list --offline` 查本地状态。安装验证时不预下载。首次真实查询会按地区下载并校验预建库。用户要求离线时所有命令加 `--offline`，不得代为下载。
- 联网时可用 `rail data check` 查看更新。用户要求最新时用 `rail data update china` 等显式更新，核对返回的 `data_date`。自动更新失败可能沿用旧版，应如实说明。同一行程后续查询可加 `--offline` 固定使用本地数据。只在用户明确要求时回退、清理或移除托管库。
- 用户已有其他地区的原始 PBF 时，用 `rail index local.osm.pbf --region local --db local.db` 自建。不要因自动安装失败就擅自下载全量原始地图。演示库只用于安装测试。

遇到疑似单向断点时，先用 `rail info` 查看 `corrections.applied` 和 `corrections.skipped`。较早的数据库可能没有这些字段。同日期的库可按 `build_id` 区分。维护数据时可按需用 `rail validate --offline --db rail.db --direction-gaps` 全库排查，候选需人工核实。普通寻路无需扫描或重建库。

## 按需核对经停站和时刻

优先使用用户提供的票据、停站表和行程记录。信息不足时，由 Agent 根据行程地区、可用工具和联网权限自行决定是否补查。以下工具仅供参考，无需随 Rail Explorer 安装。用户要求离线时只用已有资料。

| 地区 | 可选工具 | 适用场景与注意事项 |
|---|---|---|
| 中国大陆 | [TrainClaw Skill](https://github.com/AI4XE/TrainClaw) | 用 `route` 按车次和日期查询 12306 经停站、到发时间及跨日信息。核对返回的车次和始终站，避免误用搜索首条结果。 |
| 日本 | [Yahoo! 乗換案内 MCP](https://github.com/groundcobra009/yahoo-transit-mcp)（`github:groundcobra009/yahoo-transit-mcp`） | 用 `search_route` 按起终站和当地日期、时间核对线路及换乘，用 `search_station` 和 `get_timetable` 核对车站、方向和发车时刻。换乘方案可能省略中途停站。 |

只把实际乘坐区间内已确认的中间站按顺序传给 `--via`。CLI 不查时刻表，不接收车次或计划用时。

### 只乘坐全程中的一段

- 在 `rail` 模式下，如果知道同一趟车在上车前或下车后的实际停站，优先各取相邻一站，分别传 `--context-before` 和 `--context-after`。这对多条铁路共站的区间尤其有用。缺一侧就省略该侧，列车始发前、终到后以及换乘的另一趟车都不要补。没有可靠资料时只传乘车区间。
- 每个参数可重复，按行车顺序传入。上车前从远到近，下车后从近到远。仅用站名或车站 ID，重名时先核实 ID。不要传坐标或虚构的经过站。`build` 和 `batch` 在各自乘车段内使用 `context_before`、`context_after`，接受一个字符串或按序排列的字符串数组。
- 这些站只为线路连续性提供证据，不要求找到可停车的股道。寻路、站序、里程、分段时间和导出轨迹均限于 `--from` 到 `--to`。用 `--diagnostics` 核实 `legs[].diagnostics.context.before` 和 `.after` 解析到了正确车站。`shared_railways[].segment` 的第 1 段仍从上车站算起。若报错，用 `context_field` 和从 1 开始的 `context_index` 定位输入。
- 调试版和已发布版可能共用版本号。先用 `rail route --help` 确认是否有这两个选项。旧版缺少选项时，保留真实乘车区间，说明未使用前后停站，不要把它们塞入 `--via`。

例如，D125 在南京上车、杭州下车，南京的上一停站为徐州。嘉兴用核实过的车站 ID 表示。

```sh
rail route --region china --mode rail --context-before 徐州 --from 南京 --via 常州 --via 无锡 --via 上海松江 --via n8789087280 --to 杭州 --diagnostics
```

## 为每个乘车段判断交通方式

1. **先看行程证据。** 用户明确说了交通方式或指定了线路，就保留这些条件。结合票据、运营商、线路编号、途经站和实际换乘判断每一段。铁路、城际和高铁用 `rail`，地铁用 `subway`，轻轨用 `light_rail`，单轨用 `monorail`。各国叫法可能与 OSM 分类不同，用当地线路和实际轨道标签核实。
2. **信息不足时核对两端和途经点。** 用 `rail station` 排除重名，已知线路时用 `rail line` 核对。用 `rail nearby` 查看相关站点周边的 `mode`、轨道名及偏移。枢纽可能同时有多种方式。需要时按候选方式分别查附近轨道，以免排在后面的候选被默认条数截掉。不能只凭地名、距离、最近轨道或某个城市的固定规则下结论。
3. **有依据就显式传入。** 单段用 `--mode`，换乘行程逐个填写 `legs[].mode`。若仍有多种合理解释，固定起终点、途经点和线路约束，分别用候选模式试算，先不加 `-o`。也可把这些独立请求写入 JSONL 交给 `rail batch`。省略模式时 CLI 会参考起点最近的轨道，即使返回成功也要核对 `legs[].mode`。
4. **比较后再导出。** 对照线路顺序、停靠站、偏移、绕行和折返，不能只选最短或第一个能跑通的结果。`no_path` 和 `no_track` 只说明当前数据与条件下不能连通。用户明确要求的方式失败时，先核对站点、线路及库覆盖，不要静默改乘其他方式。若上下文足以判断，说明推断依据并继续。多条合理路线差异显著且无法判断时，只询问能区分它们的信息，例如乘坐的线路或一个中途站。

## 选站、选轨和换乘

- 根据用户描述确定乘车顺序。对重名、别名、平行线路和站点偏移先核对位置。搜索支持 OSM 多语言标签，`--lang` 控制显示语言。车次仅作查证停靠站的线索，优先使用票据或相应日期的可靠时刻表。不要猜测途经站。
- 起点、终点和途经点可以混用站名、要素 ID 与 WGS84 纬度,经度。KML 和 GeoJSON 坐标顺序相反。先确认来源坐标系，不要把 GCJ-02 或 BD-09 当成 WGS84。
- 同一乘车段按顺序重复 `--via`，保持轨道连续。只有实际换乘才使用 `rail build`，每段各自选轨，不绘制站内步行连线。下面的示例均需真实中国库。
- 在 `rail` 模式下，程序从车站 3 公里内的轨道反查铁路 Relation（含子关系）。相邻站附近的成员必须在关系内部经真实共享节点连通，才会列入 `diagnostics.shared_railways`。同名、在地图上交叉或同属一个 Relation 都不能单独证明可通行。缺少成员时，实际寻路仍可经合法的非成员联络线通过。
- 用 `legs[].diagnostics.shared_railways[].segment`（从 1 起）核对候选线路。有多条候选线路时，查看 `stop_candidates`。两个布尔值依次表示该区间起站和终站的 500 米候选中是否有这条线路的连通成员。`false` 仍允许经联络线接入。字段缺失时不要推断该站没有候选。
- 连续覆盖和线路延续性相同时，优先比较同一连通部分经过的中途站有多少个能匹配到候选轨道，只有相邻两段参与比较的候选线路都能明确判定 OSM `highspeed=yes/no` 时，才为速度类别一致加分。缺失或冲突的类别保持中立，不能据此推断限速。仍然并列时再看起终点和换线处的候选轨道，各线分别以本站最近的合格股道计算偏移优惠。`preferred=true` 只表示代价偏好。显式传入 `--prefer-line` 或 `--prefer-highspeed` 后由用户偏好计分，仍可利用连通性寻找站内股道。严格 `--line` 不启用自动线路推断。
- 某区间只有一条共同铁路时，也可能看到 `preferred=true`。当乘车区间内相邻两段都明确选中同一铁路的同一连通部分，且共同站有该部分的股道距站点不超过 150 米、比最近合格轨道远不超过 25 米时，程序会延续线路偏好。离开偏好线路的轨道按长度多计 25% 的寻路代价。仍允许经联络线进站，核对实际走向请看 `line_sequence`。
- 对有漏选风险的车站，用 `--diagnostics` 查看 `station_links`。`stop_index` 从 1 起，`connected_ways` 是局部可接通的轨道，`added_ways` 是补进首轮搜索的候选。只核对一侧的起终站，和检查进出两侧的途经站要区分。`relation_sides` 小于 `sides` 表示部分来向参考了邻站方位。字段为空或没有该站记录不能说明车站不通。
- 排查耗时时，分别看 `legs[].diagnostics.prepare_ms` 和 `search_ms`。若提供 `preparation`，`shape_reads` 和 `shape_hits` 分别统计准备阶段读取、复用整条轨道几何的次数。`station_skipped` 统计进站侧已排除后省掉的出站侧检查次数，不代表跳过停站。核对停站和最终选轨仍看 `stations` 与 `path`。
- 用 `expanded_by_segment` 定位展开量大的区间。若有 `reachability_states`，这部分检查已计入展开总数。`unreachable_targets` 仅列出本次候选起点、方向和里程上限下确认无法到达的停靠投影。同一条 Way 上其他位置仍可能通行。列表为空也可能是没有触发检查。
- `method=direct` 表示在站区内查找，`alternate_corridor` 表示改用其他连通的候选线路，`extended` 表示沿已识别的进出线扩大接轨查找范围至 10 公里，`distance_fallback` 表示缺少贯通证据，保留按距离补选的候选。停车位置仍限车站 500 米、坐标 100 米。最终选择看 `stations[].way_id`、`--details` 的 `path` 和 `line_sequence`。这些证据无法确认真实调度或站台号。
- `service_stop` 表示至少一个输入点选中了带 `service` 标记的轨道。查看 `stations[].service`、`way_id` 和偏移，并说明实际停靠位置未经核实。出现 `service_track` 时核对场线、专用线或其他用途，`station_siding` 表示经过侧线。经过服务轨道不代表在该处停车，别为此增加时刻表以外的停站。可用 `--diagnostics` 的 `service_tracks` 逐段核对 `segment`、`way_id`、`service` 和 `distance_m`。早期版本缺少这些字段时，不能据此推断没有经过服务轨道。
- 严格限定全程（含进出站）用 `--line`。同一乘车段沿主线行驶、经联络线进站时，用 `--prefer-line` 配合 `--via` 保持连续，检查 `--details` 中的 `line_sequence`。偏好允许走其他线路。排除用 `--avoid-line`。支持名称、ref、`r9405634` 或 `w845559692`。纯数字解释为 ref。单个 Way 通常只覆盖一小段。不得私自放宽用户约束。

```sh
rail station "Guangzhou South" --lang en --region china
rail line 京沪高铁 --region china
rail nearby --point 北京南 --radius 200 --region china
rail route --region china --mode rail --from 北京南 --via 济南西 --via 南京南 --to 上海虹桥 --details -o jinghu.kml
rail build transfer.json --region china -o transfer.geojson
```

`transfer.json` 随安装包提供。自定义换乘文件也可采用以下格式。

```json
{"legs":[{"from":"北京南","to":"天津","mode":"rail"},{"from":"天津站（地铁2号线）","to":"远洋国际中心","mode":"subway"}]}
```

## 用相邻停站的时刻复核路线

1. 读取每个乘车段的 `legs[].segments[]`，按 `index`（从 1 起）、`from` 和 `to` 匹配连续的输入点。各区间来自同一条连续路径。车站起终点会额外考虑 100 米内符合条件的轨道，途经站优先考虑相邻站共有线路和同线平行轨道。坐标不扩大候选范围。旧版 CLI 若没有 `segments`，不要猜测限速或时间。
2. 先看 `speed_coverage_pct`（有可用限速的里程百分比）和 `time_scope`。`theoretical_time_s` 按 OSM 各轨道的 `maxspeed` 计算，单位秒，不含加减速、停站和调度等待。`complete` 表示全区间有可解析标注，`covered_only` 仅累计已覆盖里程，不能当作全程用时或按比例外推。`unknown` 时为 `null`，无法作时间判断。
3. 有可靠时刻表时，由 Agent 用下一站到达时间减上一站发车时间，处理跨日、时区和夏令时。仅比较同一乘车段内能对应到时刻表的点，跳过换乘间隔。若两站间还有已知停站，扣除中间停站时间后再比。无时刻表时只报告地图推算和覆盖率。
4. 如果仅已覆盖路段的理论时间就明显超过计划用时，先核对日期、站序、重名站、轨道偏移、线路和 OSM 限速标注。可用 `--details` 和 `--diagnostics` 查看选轨，有依据时补充确认的途经站或用 `--prefer-line` 试算。保留用户的明确约束，说明仍无法消除的疑点。理论时间短于计划用时很常见，时刻吻合也无法证明列车实际走过这条轨道。
5. 相同停站可能对应多条走向。`--prefer-highspeed` 依据 OSM 的 `highspeed=yes` 标签，无法区分同样带此标签的 160、200 和 350 公里/小时线路。如果已标路段即使按其中最高限速匀速跑也赶不上时刻，应核对其他主线及进站联络线。用 `--prefer-line` 试算时保留原始停站，分别报告默认和试算结果。

## 核对渡线和道岔

- 先用真实停站连续寻路，保留用户指定的方式与线路条件。程序遵守 OSM 单向限制。在两次停站之间，同一股道不能直接掉头。转到另一条轨道时，用道岔两侧相邻的轨道点判断走行方向，排除转向超过 90° 的走法。这是几何近似，不能推断真实信号或道岔开放状态。明确传入的途经点允许换向，仍受下节的折返限制。不要凭空增加途经点来绕过道岔检查。
- 在有多个合法出口的岔口，程序按两侧各至多 30 米的轨迹比较转入服务轨、同名和偏转角。只有推荐唯一时，其他合法分支才增加相当于 1 米的代价，实际里程不变。`diagnostics.junctions` 和 `recommended` 分别统计多分支判断次数和其中有唯一推荐的次数，可能重复经过同一岔口。不要把次数当作换线次数。
- 默认允许所有带 `service` 标签的轨道通行和停靠，包括 `yard`、`spur`、`siding`、`crossover`，不要求有站台记录。连续经过这些轨道的基础寻路代价为 `500 米 + 3 × 实际长度`。混用、分成多个 Way 或经过同一乘车段的途经点只收一次进入费。离开后再次进入才另计。里程、绕行限额和理论时间按实际长度计算。若用户要求排除所有服务轨道，传 `--avoid-service`。严格 `--line` 仍排除不在限定线路中的轨道。不要自行删掉用户要求的条件。
- 如有 `legs[].diagnostics.service_cost`，`entries` 是连续进入次数，`distance_m` 是所有带 `service` 标签的轨道实际走行总长，`extra_cost_m` 是相对正线多出的等价米数（500 × 进入次数 + 2 × 总长）。不要把它加到实际行程中。未标记 `service` 的联络轨不会计入这项统计。
- 开启 `--diagnostics` 后，若有 `legs[].diagnostics.crossovers`，按 `segment`（从 1 起）核对经过的渡线。每项列出 `way_id`、实际长度 `distance_m` 和边数 `edges`。同一条 Way 可能包含多条边。`expanded_by_segment` 按区间列出累计展开次数，包含重试及连通性检查。`deferred_states` 是暂缓展开次数。字段缺失时不能据此断定没有经过渡线。
- 多条线路共站时，即使停站和时刻都吻合，也要看 `--details` 中的 `line_sequence`。例如普速列车的推算路径可能经过平行城际线。即使 `preferred=true`，也需核对关键停站附近是否实际有该线的停车轨道。3 公里内经过或 OSM 属性标注齐全都不能证明列车经由该线。先核对列车类别和线路依据，再单独试算疑点区间。若排除某线后出现 `no_path`，核查相邻轨道的单向标记、联络线和候选偏移，保留原始结果并说明疑点。不要用分段拼接冒充连续轨迹。

## 判断折返和自动重试

- 每个乘车段首轮按 **0 米掉头代价**寻路。找到不掉头的路径就直接采用。若选中的路径在途经点沿原股道掉头，或首轮搜索无解，程序会恢复原始候选，按每次掉头 **10,000 米**的代价从该段起点重搜一次，以第二轮为准。代价只用于选路，不增加实际里程或理论时间。两轮共用 50 万状态预算。输入无效、没有候选轨道或预算耗尽时直接报错。
- 两轮都限制单次连续原路返回**最多 5 公里**，恰好 5 公里允许通过。途中停站后仍沿原路返回时继续累计，分岔后结束本次计量。不同折返和换乘段分别计算。A* 会剪掉超限分支，再比较其他走法。仅有分支被剪掉不会触发第二轮。
- 用 `--diagnostics` 核对 `legs[].diagnostics.reversal_retry`。值为 `null` 表示未重搜，`reason=turn` 表示首轮路径掉头，`reason=failure` 表示首轮无解。`first_turns` 是首轮路径的掉头次数，无解时为 `null`。`first_expanded_states` 已包含在 `expanded_states` 和各区间展开数中。旧版可能缺少这些字段，不能只凭版本号判断。
- **最终路径**看 `reversal_cost.turns` 和 `reversal_cost.extra_cost_m`（等效米数），再核对 `legs[].checks.backtrack_m`（累计反向重叠米数）和 `checks.alerts`。短折返也可能触发 `backtrack` 告警。`backtrack_pruned` 只统计排除的分支。即使首轮掉头，最终路径也可能全程直行。
- 区间找不到连续路径时，如果目标车站还有其他合格投影，程序可先保留已走通的部分，回退本区间末尾最多 10 条 Way，从原方向尝试接入同一车站。不会跨过上个停站或放宽单行、服务轨、锁线和排除条件。检查 `diagnostics.local_recovery` 的 `segment`、`rejoined` 和成功时的 `rollback_ways`。局部回退是重新计算轨迹，不能当成列车实际折返。
- 每一轮内，局部恢复无解或不适用时，最多扩选一次候选股道并重算整个乘车段。`attempts`、`local_recovery`、`retry_segment` 和 `prior_backtrack_m` 描述最后一轮的选轨尝试。扩选或局部恢复成功都可能使 `attempts=2`，是否按 10 公里重搜要看 `reversal_retry`。发生重搜时，首轮尝试次数见 `reversal_retry.first_attempts`。`prior_backtrack_m` 有值表示扩选前查到超限路径，`retry_segment` 指向从折返点出发的区间。
- 仅在没有合法结果且能核实超限分支可走到终点时，CLI 才返回 `backtrack_limit`。`backtrack_probe_states` 是为核实这类路径展开的状态数，已计入总数。按 `leg`、`at`、`stop_index` 和 `segment` 定位，核对错误中的 `backtrack_m` 与 `limit_m`。索引从 1 开始。结合相邻站、时刻表和 `nearby` 核查重名站、站点偏移、平行轨道及真实换向。有依据时可补充线路偏好试算。不要为绕过限制删站、解除用户的线路约束或虚构换乘。若确有长距离原路返回，向用户说明当前限制。

## 交付前核对

- 读取标准输出 JSON，核对 `ok`、`distance_m`、每段的 `stations`、`lines`、`checks.alerts` 和整体 `warnings`。关注大偏移、绕行、折返和异常换线。`--details` 给出有方向的轨道片段，`--diagnostics` 给出候选、展开状态、耗时及进程峰值内存。
- 寻路失败时加 `--diagnostics`，查看顶层 `diagnostics`。若有 `selection`，按顺序核对各站的候选数及 `rejected` 中的过滤原因。`no_track` 表示没有符合条件的轨道（车站半径 500 米，坐标 100 米），可用 `nearby` 核实联络线、方式和站点。`no_path` 只表示当前约束和搜索范围内未找到路径。`reason=distance_pruned` 表示部分分支超出预算，无法确认更远处是否连通。`search_limit` 表示该乘车段的 50 万状态预算用尽，不能据此断定断轨。仅当 `detour_limit` 附带 `witness_m` 时才有实际超限路径的证据，不要将其当作可用路线或最短里程。
- 批量请求用 `rail batch --input requests.jsonl --region china --summary`，一行一个单段或完整行程对象。逐行检查 `row` 和 `ok`，有失败时退出码为 1。无法连通时说明出错位置和限制，保留用户给定的站点与坐标。
- 用 `-o` 指定新的 `.kml`、`.gpx` 或 `.geojson` 文件。告诉用户实际文件位置、数据日期、推算里程、换乘和异常。结果来自 OpenStreetMap 铁路网，只能推算轨迹，不能核实实际车次、站台或调度。地图数据 © OpenStreetMap contributors，ODbL 1.0。

## 生成 PNG

- 用户需要预览时，核对路线后给 `route` 或 `build` 添加 `--preview trip.png`，可与 `-o trip.kml` 同时使用。已有 KML 直接用 `rail preview trip.kml -o trip.png`，无需建库和重新寻路。默认自动选择尺寸，必要时传 `--size 1600x1200`。
- 底图请求会暴露大致区域与缩放等级，KML 留在本地。只对需要展示的最终路线按需生成，保留 OpenStreetMap 署名。禁止批量预取瓦片。离线请求不尝试 PNG，即使已有瓦片缓存也不支持。若收到 `preview_failed`，检查 `output`，保留已导出的轨迹并说明图片生成失败。
