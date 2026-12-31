本版为 Rust CLI 增加 PNG 地图预览和地区数据库自动管理。五个平台的程序与 `rail-explorer-skill.zip` 同版发布，运行时无需 Docker、Python 或 Rust 工具链。

- 已有 KML 时直接运行 `rail preview trip.kml -o trip.png`，无需铁路库。`route`、`build` 可加 `--preview trip.png` 和 `--size 1600x1200`。地图按需请求 OpenStreetMap 标准瓦片，离线明确拒绝 PNG。
- 使用 `--region china` 或 `--region japan` 查询，首次按需安装 v3 快照。`rail data` 支持查看、安装、检查更新、更新、回退、清理和移除。下载可续传，压缩包和数据库分别校验。显式指定的本地库继续使用 `--db` 或 `--data-dir`，不会被接管。
- 沿用已发布的 v3 数据。只更新程序和 Skill 时不会重建地区库。

```sh
rail route --region china --mode rail --from 北京南 --to 上海虹桥 --line 京沪高铁 -o trip.kml --preview trip.png
rail route --region japan --mode rail --from 湯河原 --to 真鶴 --summary
```

从本页下载对应平台的程序包，使用 `SHA256SUMS` 校验。在解压目录运行 `./rail route --db demo.db --from Start --via Hub --to End --summary`，预期 2,245.9 米。Windows 使用 `.\rail.exe`。

[安装说明](https://github.com/Sowevo/RailExplorer/blob/v0.4.0/docs/agent-install.md) · [命令与更新策略](https://github.com/Sowevo/RailExplorer/blob/v0.4.0/README.md) · [当前数据清单](https://github.com/Sowevo/RailExplorer/blob/main/data/manifest.json)

轨迹为基于地图的推算。地图数据 © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright)，ODbL 1.0。
