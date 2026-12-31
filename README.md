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

- **交通方式**按乘车段指定。铁路和高铁用 `--mode rail`，地铁用 `--mode subway`，另有 `light_rail` 和 `monorail`。省略时 CLI 根据起点附近的轨道推断，换乘枢纽可能出现歧义。参见 [Agent 选轨说明](skills/rail-explorer/SKILL.md)。
- **站点输入**可混用站名、站点 ID 和 WGS84 坐标，顺序为纬度、经度。搜索匹配 OSM 多语言标签，`--lang` 指定显示语言。遇到重名时请核对坐标并使用要素 ID。
- **连续途经**用 `--via`，支持多个按顺序经过的站点。到达和离开同一个途经点时保持轨道连续。
- **换乘**用 `rail build` 读取含 `legs` 数组的 JSON，分段选轨，不填补站内步行线。
- **线路约束**用 `--line` 指定可走的轨道，`--prefer-line` 和 `--avoid-line` 表示偏好和排除。均可按名称、编号、关系 ID 或 Way ID 选择。纯数字按编号处理。
- **结果核对**用 `--details` 查看有方向的轨道区间，`--diagnostics` 查看选轨候选、耗时、展开状态数和进程峰值内存。输出文件格式由 `-o` 指定的扩展名决定。

```sh
./target/release/rail route --db china.db --from 22.8944252,113.3140847 --via 虎门 --to 22.7053673,113.9498735 -o guangshen.gpx
./target/release/rail build examples/transfer.json --db china.db -o transfer.geojson
./target/release/rail batch --db china.db --input tests/china.jsonl --summary
```

`batch` 支持从标准输入逐行读取 JSON。标准输出为 JSON 或 JSONL，进度信息写入标准错误。退出码 0 表示成功，1 表示至少一条请求失败，2 表示命令行参数错误。`tests/china.jsonl` 有意包含无效坐标等错误用例，整批预期退出码为 1。

## 数据和使用范围

所有轨迹均为地图推算，无法核实具体车次、站台和列车调度。推算里程只统计轨道区间。请核对选轨、偏移和告警后再使用。

地图数据 © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright)，遵循 ODbL 1.0。使用或再分发地图数据和衍生数据库时请保留相应署名并遵守许可要求。本仓库只附带人工构造的测试网络。
