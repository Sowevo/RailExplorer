Rail Explorer 首个 Rust 正式版。无需 Python、Docker 或 Rust 工具链，解压后可直接运行。

- 根据站名、OSM ID 和坐标规划铁路、地铁、轻轨或单轨路线，支持连续途经站、独立换乘、线路筛选和批处理。
- 导出 KML、GPX、GeoJSON。`--diagnostics` 显示搜索开销及进程峰值内存。
- `rail index` 与 `rail-index` 均可从本地 PBF 生成单文件 SQLite v3，旧版 v2 数据请重新生成。

下载对应平台包与 `SHA256SUMS`，校验后解压。在解压目录运行 `./rail route --db demo.db --from Start --via Hub --to End --summary`。预期里程为 2,245.9 米。Windows 使用 `.\rail.exe`。Agent 另下载同版 `rail-explorer-skill.zip`。

[安装说明](https://github.com/Sowevo/RailExplorer/blob/v0.3.0/docs/agent-install.md) · [中国及日本数据库](https://github.com/Sowevo/RailExplorer/releases/tag/data-v3-20261230) · [测试报告](https://github.com/Sowevo/RailExplorer/blob/v0.3.0/docs/validation.md)

此版使用本地数据库，真实行程需另行下载相应地区并通过 `--db` 指定。程序升级可以复用 v3 数据库。暂不支持 PNG 预览或自动更新。轨迹为地图推算。地图数据 © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright)，ODbL 1.0。
