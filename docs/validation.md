# Rust 首轮全量验证

**结论**　先沿用单文件 SQLite v3。中国库比 v2 小 13.8%，日本库小 32.3%。在同一台机器、同一份原始数据上，六组查询的中位耗时和峰值内存均低于 Python 基线。1,040 条对照请求未发现选轨、里程或已检查错误字段的差异。

本轮覆盖[重写方案](rust-rewrite.md)中的本地建库、检索、寻路及部分导出。结果用于评估技术方案。列车实际运行路径、任意国家数据、发布与更新流程仍需独立验证。

## 两版各自从原始 PBF 建库

| 地区 | 版本 | 库 MiB | ZIP MiB | 峰值 RSS MiB | 建库秒数 |
|---|---|---:|---:|---:|---:|
| 中国 | Python v2 | 335.77 | 165.33 | 7,252.91 | 208.47 |
| 中国 | Rust v3 | 289.32 | 110.56 | 1,532.02 | 79.73 |
| 日本 | Python v2 | 139.78 | 75.59 | 4,192.32 | 147.90 |
| 日本 | Rust v3 | 94.61 | 37.12 | 734.59 | 77.06 |

每个库各建一次，含本地读写，不含下载和压缩。部分建库过程与编译等工作重叠，耗时只供估算。用 Info-ZIP `zip -6 -j` 单独压缩每个数据库，1 MiB 为 1,048,576 字节。

| 地区 | 轨道节点 | Way | 关系 | 站点要素 | v3 有向边 |
|---|---:|---:|---:|---:|---:|
| 中国 | 2,689,687 | 469,925 | 5,224 | 65,144 | 1,422,048 |
| 日本 | 807,968 | 136,796 | 2,654 | 37,874 | 341,406 |

前四项计数两版相同。v3 采用[普通 SQLite 表](../src/schema.sql)，坐标按千万分之一度保存。轨道几何只存一份节点序列，搜索时按出发节点读取有向边、目标坐标和筛选字段，选定路线后再取详细信息。查询按需读取同一个地区文件，附近检索走 R*Tree。无需分发城市分片，也无需启动时把全国路网装入内存。

用 SQLite `dbstat` 查看中国库，v3 的 `edges` 占 74.38 MiB，`way_nodes` 占 57.89 MiB，`nodes` 占 51.67 MiB，`ways` 占 22.14 MiB。v2 的 `ways` 和 `nodes` 分别占 166.53 和 74.18 MiB。两版的表职责不同。当前 v3 只保留 CLI 所需的属性，尚未添加旧网页专用的地图点索引。迁移 Web 后需要重新测量。

## 单次查询

各版本每个场景先预热一次，再各启动 30 个新进程，每轮交换执行顺序。系统文件缓存已热。外部单调时钟从启动进程前计到退出，包含数据库打开和 JSON 输出，不写轨迹文件。P95 取升序第 29 个值。RSS 为 Linux `wait4` 返回的进程峰值，取 30 次最大值。[360 次原始记录](benchmark.csv)中 `py` 表示 Python，`rs` 表示 Rust。

| 场景 | Python 中位 / P95 毫秒 | Rust 中位 / P95 毫秒 | Python / Rust 峰值 MiB | 两版里程与轨道区间数 |
|---|---:|---:|---:|---:|
| near · 北京南附近 200 米 | 69.56 / 137.90 | 4.17 / 8.26 | 19.38 / 5.55 | 前 20 项 ID、顺序和偏移一致 |
| tianjin · 北京南 → 天津 | 93.81 / 107.66 | 17.27 / 26.88 | 23.50 / 7.16 | 119,773.4 米，81 段 |
| shanghai · 北京南 → 上海虹桥 | 1,979.31 / 2,150.38 | 822.56 / 876.36 | 79.50 / 26.59 | 1,309,576.5 米，606 段 |
| via · 京沪经济南西、南京南 | 710.65 / 804.71 | 283.10 / 310.61 | 45.78 / 17.45 | 1,309,576.5 米，608 段 |
| line · 京沪限定京沪高铁 | 141.19 / 178.96 | 25.33 / 29.33 | 28.38 / 9.41 | 1,309,577.5 米，594 段 |
| japan · 湯河原 → 真鶴 | 64.65 / 69.00 | 3.46 / 5.02 | 18.75 / 5.41 | 3,271.7 米，10 段 |

寻路均使用 `--mode rail`。`via` 添加 `--via 济南西 --via 南京南`，`line` 只添加 `--line 京沪高铁`。限定线路时，北京南最近的轨道为 `w43047280`，两版都选中 `w43047279`，起点偏移 14.8 米。不限线路与限定线路的 1 米差异在同一份 PBF 上可复现。途经点会切分轨道区间，所以段数增加也可能保持相同里程。

## 正确性对照

| 地区 | 固定用例 | 抽样 | 两版成功 | 两版同类失败 | 有差异 |
|---|---:|---:|---:|---:|---:|
| 中国 | [32](../tests/china.jsonl) | 500 | 418 | 114 | 0 |
| 日本 | [8](../tests/japan.jsonl) | 500 | 413 | 95 | 0 |

[对照工具](../tools/parity.py)逐行核对行号、成败、总里程和 `--details` 下的全部 `legs`，包括站点、选轨、方向与起止位置、线路序列、偏移和告警。数值允许绝对误差 1e-8。失败用例比较 `code`、`leg`、`segment`、`selector`、`point`、`radius_m`、`limit_m`。未逐字比较错误文案、顶层说明、元数据或所有未选候选。209 条失败包括无可达路径、附近无合适轨道、绕行超限、歧义及刻意构造的非法输入。

抽样使用种子 42，按 v3 中 OSM 线路关系的站序抽取相隔 1 到 8 站的不同站对，部分改用坐标、途经点或指定关系 ID。中国抽取铁路 301、地铁 179、轻轨 14、单轨 6 条，日本分别为 433、49、12、6 条。样本来自 v3，无法独立发现建库时完全遗漏的关系。另有[人工网络测试](../tests/cli.rs)覆盖单向、立交、环线、同边切分、换乘和异常写入。

日本样本排查过两处差异。两个平行 Way 的一段几何完全相同，等成本时现保留先展开的路径。多语言站名匹配补齐了 `stop_area` 别名的优先级。修正后重新生成两国数据库并重跑全部用例。

另将两版 KML 解析成有序坐标和线色对比。限定京沪高铁的 3,051 个点及颜色 `ffd27619` 一致，湯河原至真鶴的 86 个点及颜色 `ff00a5ff` 一致。未要求 XML 排版相同。

## 同进程批处理

每个地区、每个版本另起一个进程，按上述请求顺序执行一次 `batch --offline --details`，包含错误行及其后续请求。核对每行结果后计算总吞吐量。

| 地区 | 请求数 | Python / Rust 秒数 | Python / Rust 请求每秒 | Python / Rust 峰值 MiB |
|---|---:|---:|---:|---:|
| 中国 | 532 | 15.42 / 4.70 | 34.5 / 113.1 | 82.12 / 26.63 |
| 日本 | 508 | 6.83 / 1.62 | 74.4 / 313.0 | 86.85 / 25.22 |

批处理和建库数据都是单次观测。尚未测量冷盘、建库临时磁盘峰值、长期内存变化，或把纯搜索、展示属性和导出计时逐项拆开。在线预览、自动更新和 Web 不在本轮范围内。

## 复现

- Debian 13 x86-64，AMD EPYC 9V74，配额 4 CPU、16 GiB 内存，32 GiB overlay 文件系统。
- Python 3.12.14，直接运行[原仓库 ea46a20 的源码](https://github.com/Sowevo/rail-explorer/tree/ea46a20ebf8c4e8b1f164354eba5cacb30f8f9b8)，osmium 4.3.1、Pillow 13.0.0、tqdm 4.70.1、quickjs-ng 0.18.0.2。
- Rust 0.3.0-alpha.1，rustc 1.101.0，默认 release 配置，依赖版本见 [Cargo.lock](../Cargo.lock)。CLI 和建库器运行时均无需 Python。
- [Geofabrik 中国](https://download.geofabrik.de/asia/china.html)与[日本](https://download.geofabrik.de/asia/japan.html)全量提取，PBF 时间均为 `2026-12-30T21:21:26Z`。[原始数据、数据库、ZIP 和请求集的 SHA-256](validation.sha256)用于标识这次实验。换用更新的 PBF 时必须为两版同时重建数据库，站点 ID 和里程可能变化。构建时间、文件名或 ZIP 时间戳也可能改变产物摘要。

以下命令从 Rust 仓库根目录执行。先准备好旧仓库的上述提交及其 Python 环境，并将两份原始文件保存为 `china.osm.pbf` 和 `japan.osm.pbf`。所有输出放在新目录中。

```sh
cargo test --locked
cargo build --release --locked
py=/path/to/venv/bin/python
old=/path/to/rail-explorer/app/rail_cli.py
mkdir -p target/check
for region in china japan; do
  "$py" "$old" index "$PWD/$region.osm.pbf" --offline --data-dir "$PWD/target/check/py-$region" || exit 1
  ./target/release/rail index "$region.osm.pbf" --region "$region" --db "target/check/$region.db" || exit 1
  "$py" tools/parity.py --oracle "$py" "$old" \
    --v2 "target/check/py-$region/current/rail.db" --v3 "target/check/$region.db" \
    --cases "tests/$region.jsonl" --sample 500 --seed 42 --out "target/check/$region-compare" || exit 1
done
```

每组对照生成 `requests.jsonl`、`python.jsonl`、`rust.jsonl` 和 `comparison.json`。两版的 `batch` 遇到失败行时均应继续并返回 1，对照工具发现差异时才以失败状态退出。数据 © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright)，ODbL 1.0。
