---
name: rail-explorer
description: 使用 Rail Explorer Rust CLI 搜索 OSM 铁路、地铁、轻轨和单轨，按站点和坐标推算乘车行程，检查选轨与换乘并导出 KML、GPX、GeoJSON 或在线地图 PNG 预览。适用于铁路旅行轨迹补录、世界迷雾和铁路连通性检查。
---

# 铁路轨迹补录

## 准备数据

- 先确认 `rail --version` 为 0.4.0 或更高版本。安装或获取地区文件请读[安装指南](https://github.com/Sowevo/RailExplorer/blob/main/docs/agent-install.md)。无需 Docker。使用已安装程序的真实路径，避免调用旧 Python 版。
- 优先使用用户指定的数据库或目录，用 `rail info --db /path/to/rail.db` 核对地区和日期。用户没有指定路径时，按需传 `--region china` 或 `--region japan`。先用 `rail data list --offline` 查本地状态。安装验证时不预下载。首次真实查询会按地区下载并校验预建库。用户要求离线时所有命令加 `--offline`，不得代为下载。
- 联网时可用 `rail data check` 查看更新。用户要求最新时用 `rail data update china` 等显式更新，核对返回的 `data_date`。自动更新失败可能沿用旧版，应如实说明。同一行程后续查询可加 `--offline` 固定使用本地数据。只在用户明确要求时回退、清理或移除托管库。
- 用户已有其他地区的原始 PBF 时，用 `rail index local.osm.pbf --region local --db local.db` 自建。不要因自动安装失败就擅自下载全量原始地图。演示库只用于安装测试。

## 为每个乘车段判断交通方式

1. **先看行程证据。** 用户明确说了交通方式或指定了线路，就保留这些条件。结合票据、运营商、线路编号、途经站和实际换乘判断每一段。铁路、城际和高铁用 `rail`，地铁用 `subway`，轻轨用 `light_rail`，单轨用 `monorail`。各国叫法可能与 OSM 分类不同，用当地线路和实际轨道标签核实。
2. **信息不足时核对两端和途经点。** 用 `rail station` 排除重名，已知线路时用 `rail line` 核对。用 `rail nearby` 查看相关站点周边的 `mode`、轨道名及偏移。枢纽可能同时有多种方式。需要时按候选方式分别查附近轨道，以免排在后面的候选被默认条数截掉。不能只凭地名、距离、最近轨道或某个城市的固定规则下结论。
3. **有依据就显式传入。** 单段用 `--mode`，换乘行程逐个填写 `legs[].mode`。若仍有多种合理解释，固定起终点、途经点和线路约束，分别用候选模式试算，先不加 `-o`。也可把这些独立请求写入 JSONL 交给 `rail batch`。省略模式时 CLI 会参考起点最近的轨道，即使返回成功也要核对 `legs[].mode`。
4. **比较后再导出。** 对照线路顺序、停靠站、偏移、绕行和折返，不能只选最短或第一个能跑通的结果。`no_path` 和 `no_track` 只说明当前数据与条件下不能连通。用户明确要求的方式失败时，先核对站点、线路及库覆盖，不要静默改乘其他方式。若上下文足以判断，说明推断依据并继续。多条合理路线差异显著且无法判断时，只询问能区分它们的信息，例如乘坐的线路或一个中途站。

## 选站、选轨和换乘

- 根据用户描述确定乘车顺序。对重名、别名、平行线路和站点偏移先核对位置。搜索支持 OSM 多语言标签，`--lang` 控制显示语言。车次仅作查证停靠站的线索，优先使用票据或相应日期的可靠时刻表。不要猜测途经站。
- 起点、终点和途经点可以混用站名、要素 ID 与 WGS84 纬度,经度。KML 和 GeoJSON 坐标顺序相反。先确认来源坐标系，不要把 GCJ-02 或 BD-09 当成 WGS84。
- 同一乘车段按顺序重复 `--via`，保持轨道连续。只有实际换乘才使用 `rail build`，每段各自选轨，不绘制站内步行连线。下面的示例均需真实中国库。
- 限定线路用 `--line`，偏好用 `--prefer-line`，排除用 `--avoid-line`。支持名称、ref、`r9405634` 或 `w845559692`。纯数字解释为 ref。单个 Way 通常只覆盖一小段。不得私自放宽用户约束。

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

## 交付前核对

- 读取标准输出 JSON，核对 `ok`、`distance_m`、每段的 `stations`、`lines`、`checks.alerts` 和整体 `warnings`。关注大偏移、绕行、折返和异常换线。`--details` 给出有方向的轨道片段，`--diagnostics` 给出候选、展开状态、耗时及进程峰值内存。
- 批量请求用 `rail batch --input requests.jsonl --region china --summary`，一行一个单段或完整行程对象。逐行检查 `row` 和 `ok`，有失败时退出码为 1。无法连通时说明出错位置和限制，保留用户给定的站点与坐标。
- 用 `-o` 指定新的 `.kml`、`.gpx` 或 `.geojson` 文件。告诉用户实际文件位置、数据日期、推算里程、换乘和异常。结果来自 OpenStreetMap 铁路网，只能推算轨迹，不能核实实际车次、站台或调度。地图数据 © OpenStreetMap contributors，ODbL 1.0。

## 生成 PNG

- 用户需要预览时，核对路线后给 `route` 或 `build` 添加 `--preview trip.png`，可与 `-o trip.kml` 同时使用。已有 KML 直接用 `rail preview trip.kml -o trip.png`，无需建库和重新寻路。默认自动选择尺寸，必要时传 `--size 1600x1200`。
- 底图请求会暴露大致区域与缩放等级，KML 留在本地。只对需要展示的最终路线按需生成，保留 OpenStreetMap 署名。禁止批量预取瓦片。离线请求不尝试 PNG，即使已有瓦片缓存也不支持。若收到 `preview_failed`，检查 `output`，保留已导出的轨迹并说明图片生成失败。
