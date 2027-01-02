Rail Explorer v0.4.1 改进了多站连续寻路、枢纽选轨和折返判断。请下载同一版本的程序包和 `rail-explorer-skill.zip`，可继续使用已有的 SQLite v3 地区库。

## 寻路和诊断

- 只乘坐一段行程时，可用 `--context-before` 和 `--context-after` 提供同一趟车在乘车区间外的相邻停站。这些站只帮助判断线路走向，不计入里程和导出轨迹。
- 结合相邻站共有的铁路、进出站连通性和道岔方向选择股道。默认允许经过渡线、侧线和场线，连续使用时加计选路代价。需要严格排除时用 `--avoid-service`。
- 首轮掉头代价为 0 米。若选中的路径在途经点沿原股道掉头，或首轮搜索无解，按每次掉头等效 10 公里重搜。两轮都限制单次连续折返最多 5 公里。用 `--diagnostics` 查看 `reversal_retry` 和最终的 `reversal_cost`。
- `segments` 给出每个区间的理论运行时间和限速覆盖率。Skill 说明了如何与时刻表逐段核对。缺少限速标注时，理论时间只覆盖已标注的里程。

## 安装与数据

使用本页的 `SHA256SUMS` 校验下载文件。在程序解压目录运行以下命令，预期版本为 `rail 0.4.1`，演示路线为 2,245.9 米。Windows 使用 `.\rail.exe`。

```sh
./rail --version
./rail route --offline --db demo.db --from Start --via Hub --to End --summary
```

本次未替换中日预建库。新增的[轨道修正规则](https://github.com/Sowevo/RailExplorer/blob/v0.4.1/data/README.md)只在新建库时应用。可用 `rail validate --db rail.db --direction-gaps` 只读检查疑似单向断点。

[安装说明](https://github.com/Sowevo/RailExplorer/blob/v0.4.1/docs/agent-install.md) · [使用指南](https://github.com/Sowevo/RailExplorer/blob/v0.4.1/README.md) · [44 趟回归对照](https://github.com/Sowevo/RailExplorer/blob/v0.4.1/docs/validation.md#两轮寻路对照) · [当前数据清单](https://github.com/Sowevo/RailExplorer/blob/main/data/manifest.json)

轨迹为基于地图的推算。地图数据 © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright)，ODbL 1.0。
