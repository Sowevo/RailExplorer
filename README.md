# Rail Explorer

根据 OpenStreetMap 铁路网补画旅行轨迹。给出起点、终点和可选的途经点，`rail` 会沿可连接的轨道推算路线，并导出 KML、GPX 或 GeoJSON。支持铁路、地铁、轻轨和单轨。

**Rust 开发版 · 0.3.0-alpha.1**　[重写方案](docs/rust-rewrite.md) · [中日全量对照](docs/validation.md) · [原 Python 项目与网页](https://github.com/Sowevo/rail-explorer)

当前版本支持本地 PBF 建库和离线 CLI。预编译发布包、数据库自动更新、在线 PNG、Agent Skill 和 Web 迁移仍在计划中。这里只读项目数据格式 v3，旧项目的 SQLite v2 库需要从原始 PBF 重新生成。

## 先用内置小样本跑一次

从仓库根目录执行。编译需要新版稳定 Rust、Cargo 和 C 编译器，首次构建需获取依赖。可执行文件内置 SQLite，运行时无需 Python、Docker、浏览器或地图服务。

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

`rail index` 和 `rail-index` 调用同一个 Rust 建库器。`--db` 直接指定文件，`--data-dir` 指定包含 `rail.db` 的目录，也可通过 `RAIL_DATA_DIR` 设定默认路径。查询时 `--region` 用于核对已打开数据库的地区。当前版本不联网下载数据。

- **站点输入**可混用站名、站点 ID 和 WGS84 坐标，顺序为纬度、经度。搜索匹配 OSM 多语言标签，`--lang` 指定显示语言。遇到重名时请核对坐标并使用要素 ID。
- **连续途经**用 `--via`，支持多个按顺序经过的站点。到达和离开同一个途经点时保持轨道连续。
- **换乘**用 `rail build` 读取含 `legs` 数组的 JSON，分段选轨，不填补站内步行线。
- **线路约束**用 `--line` 指定可走的轨道，`--prefer-line` 和 `--avoid-line` 表示偏好和排除。均可按名称、编号、关系 ID 或 Way ID 选择。纯数字按编号处理。
- **结果核对**用 `--details` 查看有方向的轨道区间，`--diagnostics` 查看选轨候选、耗时和展开状态数。输出文件格式由 `-o` 指定的扩展名决定。

```sh
./target/release/rail route --db china.db --from 22.8944252,113.3140847 --via 虎门 --to 22.7053673,113.9498735 -o guangshen.gpx
./target/release/rail build examples/transfer.json --db china.db -o transfer.geojson
./target/release/rail batch --db china.db --input tests/china.jsonl --summary
```

`batch` 支持从标准输入逐行读取 JSON。标准输出为 JSON 或 JSONL，进度信息写入标准错误。退出码 0 表示成功，1 表示至少一条请求失败，2 表示命令行参数错误。`tests/china.jsonl` 有意包含无效坐标等错误用例，整批预期退出码为 1。

## 数据和使用范围

所有轨迹均为地图推算，无法核实具体车次、站台和列车调度。推算里程只统计轨道区间。请核对选轨、偏移和告警后再使用。

地图数据 © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright)，遵循 ODbL 1.0。使用或再分发地图数据和衍生数据库时请保留相应署名并遵守许可要求。本仓库只附带人工构造的测试网络。
