# 维护建库修正

[corrections.json](corrections.json) 统一维护已核查的修正。两个建库入口在生成 SQLite 的轨道属性和有向边之前应用同一份规则。修改仅限新建的数据库，不写回 OSM、原始 PBF 或已安装的库。无需在寻路时提供规则文件。

## 查找和核实

```sh
rail validate --offline --db china.db --direction-gaps
```

`direction_gaps` 列出同名同编号、无分岔的短距离单向断点，一端只有两条入边，另一端只有两条出边。只检查不超过 100 米、最多 8 条边的连续轨道。每项给出位置、疑似反向的 Way 和两端相邻的 Way。检查只读，不会直接将候选加入规则。需先核查原始 OSM 节点顺序、单向标记、相邻轨道和代表性路线。

## 添加规则

- 每个问题一个唯一的 `id`，注明 `region`、`reason` 和 `ways`。地区与建库时的 `--region` 精确匹配，省略地区时为 `custom`。
- 按原始顺序列出每条 Way 的完整 `nodes` 和应匹配的原始标签 `expect`。只写 `expect` 的相邻轨道作为校验条件。任一 Way 缺失、节点顺序变化或指定标签不符，整组跳过并记录原因，包括上游已修好的情况。
- `set` 仅允许 `oneway`（yes、-1、no）、`highspeed`（yes、no）、`service`（crossover、yard、siding、spur）和 `maxspeed`（正整数 km/h）。值写成字符串。`null` 在 `expect` 中表示原标签不存在，在 `set` 中表示删除。每个变更必须声明旧值。冲突或无效配置会使建库失败。
- 默认使用编译时内置的规则。调试时可传 `--corrections 文件路径` 整体替换规则，传入内容为 `[]` 的文件可建立未修正的对照库。

```sh
rail index china.osm.pbf --region china --db test.db --corrections data/corrections.json
rail info --offline --db test.db
rail route --offline --db test.db --mode rail --from 无锡 --to 苏州 --line 京沪线
```

查看 `corrections.applied` 的修改前后值和 `corrections.skipped` 的原因。无适用地区规则的库可没有此字段。地区规则摘要写入 `corrections.sha256` 和 `build_id`，`source_sha256` 仍对应原始文件。若上游已经改正，复核后从规则文件删除对应条目。
