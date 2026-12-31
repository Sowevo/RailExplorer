---
name: rail-explorer
description: 使用 Rail Explorer Rust CLI 搜索 OSM 铁路、地铁、轻轨和单轨，按站点和坐标推算乘车行程，检查选轨与换乘并导出 KML、GPX 或 GeoJSON。适用于铁路旅行轨迹补录、世界迷雾和铁路连通性检查。
---

# 铁路轨迹补录

## 准备数据

- 先确认 `rail --version` 为 Rust 版。安装或获取地区文件请读[安装指南](https://github.com/Sowevo/RailExplorer/blob/main/docs/agent-install.md)。无需 Docker。使用已安装程序的真实路径，避免调用旧 Python 版。
- 本版明确传入 `--db`。优先使用用户指定的 v3 文件。用 `rail info --db china/rail.db` 核对地区、数据日期、格式。首次使用一个库时运行 `rail validate --db china/rail.db`。不要用演示库计算真实行程。用户要求离线时仅使用本地数据。
- 中国和日本各有一份预建库。其他地区可运行 `rail index local.osm.pbf --region local --db local.db`。只有在用户需要且资源允许时才从原始文件建库。输出文件需使用未占用的路径。

## 选站、选轨和换乘

- 根据用户描述确定乘车顺序。对重名、别名、平行线路和站点偏移先核对位置。搜索支持 OSM 多语言标签，`--lang` 控制显示语言。车次仅作查证停靠站的线索，优先使用票据或相应日期的可靠时刻表。不要猜测途经站。
- 起点、终点和途经点可以混用站名、要素 ID 与 WGS84 纬度,经度。KML 和 GeoJSON 坐标顺序相反。先确认来源坐标系，不要把 GCJ-02 或 BD-09 当成 WGS84。
- 同一乘车段按顺序重复 `--via`，保持轨道连续。只有实际换乘才使用 `rail build`，每段各自选轨，不绘制站内步行连线。下面的示例均需真实中国库。
- 限定线路用 `--line`，偏好用 `--prefer-line`，排除用 `--avoid-line`。支持名称、ref、`r9405634` 或 `w845559692`。纯数字解释为 ref。单个 Way 通常只覆盖一小段。不得私自放宽用户约束。

```sh
rail station "Guangzhou South" --lang en --db china/rail.db
rail line 京沪高铁 --db china/rail.db
rail nearby --point 北京南 --radius 200 --db china/rail.db
rail route --db china/rail.db --mode rail --from 北京南 --via 济南西 --via 南京南 --to 上海虹桥 --details -o jinghu.kml
rail build transfer.json --db china/rail.db -o transfer.geojson
```

`transfer.json` 随安装包提供。自定义换乘文件也可采用以下格式。

```json
{"legs":[{"from":"北京南","to":"天津","mode":"rail"},{"from":"天津站（地铁2号线）","to":"远洋国际中心","mode":"subway"}]}
```

## 交付前核对

- 读取标准输出 JSON，核对 `ok`、`distance_m`、每段的 `stations`、`lines`、`checks.alerts` 和整体 `warnings`。关注大偏移、绕行、折返和异常换线。`--details` 给出有方向的轨道片段，`--diagnostics` 给出候选、展开状态、耗时及进程峰值内存。
- 批量请求用 `rail batch --input requests.jsonl --db china/rail.db --summary`，一行一个单段或完整行程对象。逐行检查 `row` 和 `ok`，有失败时退出码为 1。无法连通时说明出错位置和限制，保留用户给定的站点与坐标。
- 用 `-o` 指定新的 `.kml`、`.gpx` 或 `.geojson` 文件。告诉用户实际文件位置、数据日期、推算里程、换乘和异常。当前版本不生成 PNG。结果来自 OpenStreetMap 铁路网，只能推算轨迹，不能核实实际车次、站台或调度。地图数据 © OpenStreetMap contributors，ODbL 1.0。
