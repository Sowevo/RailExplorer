适用于 Rail Explorer Rust CLI 的单文件 SQLite v3 铁路数据库。原始数据时间为 2026-12-30 21:21:26 UTC，由 0.3.0 建库并校验。

- 中国下载 `china.zip`，日本下载 `japan.zip`。请用本页 `SHA256SUMS` 检查文件，分别解压至 `china` 和 `japan` 目录，各含 `rail.db` 和数据许可说明。
- 运行 `rail validate --db china/rail.db --region china` 或 `rail validate --db japan/rail.db --region japan` 核对后查询。`manifest.json` 记录数据日期、来源摘要、构建编号、大小及校验值。
- [下载 CLI 与 Skill](https://github.com/Sowevo/RailExplorer/releases/latest)。本页仅发布数据，升级兼容的程序可以继续使用已有数据库。

数据库包含来自 [Geofabrik](https://download.geofabrik.de/) 区域提取文件的 OpenStreetMap 铁路要素。© [OpenStreetMap contributors](https://www.openstreetmap.org/copyright)。衍生数据库依据 [ODbL 1.0](https://opendatacommons.org/licenses/odbl/1-0/) 分发。
