# Rail Explorer

根据 OpenStreetMap 铁路网补画旅行轨迹。给出起点、终点和可选的途经点，`rail` 会沿可连接的轨道推算路线，并导出 KML、GPX 或 GeoJSON，也能生成带在线地图底图的 PNG。支持铁路、地铁、轻轨和单轨。

**[下载正式版](https://github.com/Sowevo/RailExplorer/releases/latest)** · [数据清单](data/manifest.json) · [安装指南](docs/agent-install.md) · [实测](docs/validation.md) · [重写方案](docs/rust-rewrite.md) · [旧版网页项目](https://github.com/Sowevo/rail-explorer)

## 让 Agent 安装

复制下面这段话给 Agent。

```text
请按照以下地址的说明，安装 Rail Explorer CLI 和 Skill，并完成安装验证。
https://github.com/Sowevo/RailExplorer/blob/main/docs/agent-install.md
```

## 手动安装

从正式发布页下载对应系统和架构的压缩包，用同一页的 `SHA256SUMS` 校验并解压。进入解压目录，Windows 将 `./rail` 换成 `.\rail.exe`。运行程序无需 Python、Docker、浏览器或 Rust 工具链。

```sh
./rail --version
./rail validate --db demo.db
./rail route --db demo.db --from Start --via Hub --to End --summary
```

安装包自带的虚拟网络只用于验证。实际查询时用 `--region` 选择地区，首次联网按需下载预建库。已有 v3 数据库可以直接用 `--db` 指定路径。

## 寻路和在线预览

```sh
./rail route --region china --mode rail --from 北京南 --to 上海虹桥 --line 京沪高铁 -o trip.kml --preview trip.png
./rail route --region japan --mode rail --from 湯河原 --to 真鶴 --summary
./rail build transfer.json --region china --preview transfer.png
./rail preview trip.kml -o large.png --size 1600x1200
```

`rail preview` 只需要本地 KML，支持多段 LineString 和文件内的线色样式。只读取坐标与样式，不跟随 KML 中的外部链接。`route` 和 `build` 可以只传 `--preview`，也可以同时导出轨迹。若底图请求失败，程序保留已写好的轨迹并返回 `preview_failed` 和文件路径。所有输出使用新文件名。

- 默认按轨迹方向选择尺寸。指定 `--size 宽x高` 时每边 600 到 3200 像素，长边最多为短边的 2.5 倍。KML 最大 32 MiB。
- 请求 PNG 时，程序根据可见范围读取并缓存 [OpenStreetMap 标准瓦片](https://operations.osmfoundation.org/policies/tiles/)。只发送瓦片编号，服务方能推知大致区域和缩放等级。KML、站名和用户行程留在本地。请保留图中署名，勿批量下载瓦片或预取地图。
- `--offline` 或 `RAIL_OFFLINE=1` 禁止程序联网。有缓存时也会在寻路和写文件前拒绝 PNG 请求，返回 `preview_offline`。已有数据库时仍可离线搜索、规划和导出轨迹。
- 预览使用系统字体。如中文或日文站名缺字，可通过 `RAIL_PREVIEW_FONT` 指定覆盖所需文字的 TTF、OTF 或 TTC 文件。没有合适字体时会退回通用标记。

## 自动管理地区数据库

```sh
./rail data list                # 可用地区、压缩前后大小、已装版本
./rail data list --offline      # 本地状态及缓存的清单
./rail data install japan       # 提前安装，也可修复损坏的当前库
./rail data check               # 只刷新清单，查看 update
./rail data update japan        # 显式更新并解除回退锁定
./rail data update --all        # 仅更新已经托管的地区
./rail data rollback japan      # 交换当前版与上一版，暂停自动更新
./rail data clean               # 清理多余版本和断点文件
./rail data remove japan        # 删除该地区的托管库，包括回退版本
```

- `station`、`line`、`nearby`、`route`、`build`、`batch` 使用 `--region china` 或 `--region japan` 时按需安装。`build` 也接受 JSON 顶层的 `region`。`info` 与 `validate` 只检查已有库。未指定地区或路径时读取当前目录的 `rail.db`。
- 程序从 [v3 清单](data/manifest.json) 查找对应地区的数据包，断点续传并分别核对 ZIP 和数据库的 SHA-256，校验地区、版本、元数据和索引后再切换。保留上一版以便回退。自动更新失败会提示并沿用有效旧库，显式更新失败则返回非零退出码。
- 默认数据日期满 7 天才检查更新，每个地区自动检查最多每天一次。可设 `RAIL_AUTO_UPDATE=30d` 或 `never`。禁用自动更新仍允许首次安装，完全断网请用 `--offline`。回退后运行 `rail data update 地区` 恢复。
- 缓存默认在用户目录的 `.cache/rail-explorer/v3` 下，可用 `RAIL_CACHE_DIR` 更改。指定 `--db`、`--data-dir` 或 `RAIL_DATA_DIR` 时，查询只使用给定文件或目录。自建库与手动解压的库不会被自动管理。使用可信镜像可设置 `RAIL_MANIFEST_URL` 为 HTTPS 清单地址。
- CLI 与数据独立发布。升级程序可继续使用已有 v3 库，v2 库需从 PBF 重建。当前自动管理针对预建的 SQLite 文件。其他地区可从本地 PBF 自行建库。

## 从源码构建

从仓库根目录执行。编译需要新版稳定 Rust、Cargo 和 C 编译器，首次构建需获取依赖。可执行文件内置 SQLite。

```sh
cargo build --release --locked
./target/release/rail index tests/fixtures/network.osm.pbf --db target/demo.db
./target/release/rail validate --db target/demo.db
./target/release/rail route --db target/demo.db --from Start --via Hub --to End --details -o target/demo.kml
```

样本是专门构造的虚拟轨道。Hub 最近的股道与起终点不连通，程序会选另一条经过 Hub 附近的轨道。预期里程为 **2,245.9 米**。建库和导出都拒绝覆盖已有文件，重跑请使用新文件名或直接查询已有库。

## 使用实际铁路数据

从 [Geofabrik](https://download.geofabrik.de/) 取得当地 `.osm.pbf` 文件。下面的例子假设已有中国全量提取文件。建库需要额外空间写入和校验临时库，每次查询只需保留一个 `.db` 文件。

```sh
./target/release/rail-index china-latest.osm.pbf --region china --db china.db
./target/release/rail info --db china.db
./target/release/rail station "Guangzhou South" --lang en --db china.db
./target/release/rail line 京沪高铁 --db china.db
./target/release/rail nearby --point 北京南 --radius 200 --db china.db
./target/release/rail route --db china.db --mode rail --from 北京南 --via 济南西 --via 南京南 --to 上海虹桥 --details -o jinghu.kml
```

`rail index` 和 `rail-index` 调用同一个 Rust 建库器。`--db` 直接指定文件，`--data-dir` 指定包含 `rail.db` 的目录，也可通过 `RAIL_DATA_DIR` 设定默认路径。指定本地路径时，`--region` 用于核对已打开数据库的地区。

建库时自动应用[已核查的修正规则](data/README.md)，使用 `rail info` 查看修正记录。可用 `rail validate --db rail.db --direction-gaps` 只读排查疑似单向断点。已有数据库保持不变。

- **交通方式**按乘车段指定。铁路和高铁用 `--mode rail`，地铁用 `--mode subway`，另有 `light_rail` 和 `monorail`。省略时 CLI 根据起点附近的轨道推断，换乘枢纽可能出现歧义。参见 [Agent 选轨说明](skills/rail-explorer/SKILL.md)。
- **站点输入**可混用站名、站点 ID 和 WGS84 坐标，顺序为纬度、经度。搜索匹配 OSM 多语言标签，`--lang` 指定显示语言。遇到重名时请核对坐标并使用要素 ID。
- **连续途经**用 `--via`，支持多个按顺序经过的站点。到达和离开同一个途经点时保持轨道连续。起终站额外考虑 100 米内的合格轨道，途经站优先补选相邻站共有线路和同线平行轨道。仍遵守 OSM 单向限制。
- **区间外停站**用 `--context-before` 和 `--context-after` 提供同一趟车在上车前、下车后的已知停站，按行车顺序重复传站名或车站 ID。它们只辅助铁路选线，不延长乘车区间或导出轨迹。JSON 每段可用 `context_before`、`context_after`，值为字符串或字符串数组。见[宁杭六趟对照](docs/validation.md#南京到杭州的区间外停站)。
- **相邻站选轨**在铁路模式下，从各站 3 公里内的轨道反查 `route=railway`，递归展开子关系，按共享节点筛选连通部分。连续覆盖和线路延续性相同时，优先选择在更多同线途经站有合格轨道的线路。相邻两段参加比较的线路都有明确的 `highspeed` 类别时，才比较类别是否延续。相邻两段都选中同一条铁路的同一连通部分，且共同车站有贴近站点的成员股道时，只有一条候选线路的区间也会延续该偏好。车站 500 米内没有该线路的候选轨道时，仍保留 3 公里内的线路，允许经联络线进出站。用户给出的软偏好优先。严格锁线仍要求实际路径都在限定范围内。
- **站内接轨**从候选股道的投影处核对来向和去向，补入能贯通两侧、可能被距离筛掉的股道。进出线不通时可尝试其他连通线路，必要时扩至 10 公里查找联络线。停车投影仍限车站 500 米和坐标 100 米。用 `--diagnostics` 查看 `shared_railways`、`station_links` 和 `service_tracks`，用 `--details` 查看最终线路顺序。
- **道岔和渡线**在两个输入点之间，禁止原地掉头和经过道岔时转向超过 90°。若有多个合法出口，比较两侧各至多 30 米的轨迹、服务轨属性、同名及转角。存在唯一推荐时其他分支额外计 1 米代价。用 `--diagnostics` 查看各区间的 `expanded_by_segment`。
- **轨道用途**默认允许经过及停靠所有带 `service` 标签的轨道，包括场线 `yard`、专用线 `spur`、侧线 `siding` 和渡线 `crossover`。无需站台记录。连续经过这类轨道的基础寻路代价为 `500 米 + 3 × 实际长度`，切换类型、跨越道岔或途经点不重复收费。回到正线再进入才重新计算。里程、限速时间和绕行上限按实际距离计算。传 `--avoid-service` 同时禁止通行和停靠。
- **核对轨道用途**用 `stations[].service` 查看所选停靠轨道的标记。出现 `service_stop` 时请核实停车位置。诊断字段 `service_tracks` 列出区间、轨道用途、Way ID 和距离，`service_cost` 汇总连续进入次数、里程和额外代价。地图连通不能证明客车获准在此行驶或停靠。[中国全量库对照](docs/validation.md#所有服务轨道参与寻路)包含内江北接轨案例。
- **局部恢复**若目标站仍有未尝试的合格轨道，可按原方向从当前区间末端最多回退 10 条 Way，保留已走通的前缀并重新接轨。查看 `local_recovery` 判断是否接回。操作不改变停站，也不在断点间补画直线。
- **折返检查**首轮掉头代价为 0 米。若选中的路径在途经点沿原股道掉头，或首轮搜索无解，程序从该乘车段起点重搜一次，每次掉头计等效 10 公里，不增加实际里程或理论时间。两轮共用 50 万状态预算，每轮最多扩大一次候选。单次连续原路返回最多 5 公里，途中停站继续累计，独立折返分别计算。用 `--diagnostics` 查看重搜原因 `reversal_retry`、排除次数 `backtrack_pruned` 和最终掉头代价 `reversal_cost`。见[44 趟两轮寻路对照](docs/validation.md#两轮寻路对照)和[京沈七趟对照](docs/validation.md#唐山站折返与线路延续)。
- **换乘**用 `rail build` 读取含 `legs` 数组的 JSON，分段选轨，不填补站内步行线。
- **线路约束**用 `--line` 严格限定全程轨道，包含进出站。车站在 500 米内、坐标在 100 米内必须有符合约束的轨道。允许走联络线时用 `--prefer-line`，让指定线路优先参与选轨和寻路。用 `--avoid-line` 排除线路。均可按名称、编号、关系 ID 或 Way ID 选择。纯数字按编号处理。
- **结果核对**用 `--details` 查看有方向的轨道区间，`--diagnostics` 查看选轨候选、耗时、展开状态数和进程峰值内存。失败时在顶层 `diagnostics` 查看候选、被过滤的轨道示例和重试情况。输出文件格式由 `-o` 指定的扩展名决定。

```sh
./target/release/rail route --db china.db --from 22.8944252,113.3140847 --via 虎门 --to 22.7053673,113.9498735 -o guangshen.gpx
./target/release/rail route --db china.db --mode rail --context-before 徐州 --from 南京 --via 常州 --via 无锡 --via 上海松江 --via n8789087280 --to 杭州 --diagnostics
./target/release/rail build examples/transfer.json --db china.db -o transfer.geojson
./target/release/rail batch --db china.db --input tests/china.jsonl --summary
```

`batch` 支持从标准输入逐行读取 JSON。标准输出为 JSON 或 JSONL，进度信息写入标准错误。退出码 0 表示成功，1 表示至少一条请求失败，2 表示命令行参数错误。`tests/china.jsonl` 有意包含无效坐标等错误用例，整批预期退出码为 1。

## 分段里程和理论运行时间

`route`、`build` 和 `batch` 的 JSON 在 `legs[].segments[]` 中按输入顺序列出相邻点之间的区间，`--summary` 也保留这些字段。每段的 `distance_m` 是选中路径的实际轨道长度。`speed_covered_m` 与 `speed_coverage_pct` 分别表示有可解析 OSM `maxspeed` 的里程和里程占比。

`theoretical_time_s` 将每段已覆盖轨道的长度除以对应限速后累加，单位为秒。请结合 `time_scope` 解读。

| 值 | 时间范围 |
|---|---|
| `complete` | 整个区间均有可用限速 |
| `covered_only` | 只累计有可用限速的部分，不为缺失里程补速度 |
| `unknown` | 无可用限速，时间为 `null` |

时间不含加减速、停站及调度等待。CLI 不接入时刻表。Agent 可参考 [Skill](skills/rail-explorer/SKILL.md) 对照计划到发时间，排查绕行或地图标注问题。

## 数据和使用范围

所有轨迹均为地图推算，无法核实具体车次、站台和列车调度。推算里程只统计轨道区间。请核对选轨、偏移和告警后再使用。

地图数据 © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright)，遵循 ODbL 1.0。使用或再分发地图数据和衍生数据库时请保留相应署名并遵守许可要求。本仓库只附带人工构造的测试网络。
