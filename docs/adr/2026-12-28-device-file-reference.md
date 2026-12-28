# 设备文件改用 fileReference（0.29.0）

## 决定

设备产生的文件由 Relay 登记和保存，结果用平台标准的 `fileReference: {scope, fileId}` 表示。
Bridge Agent 不再把这些文件写进“个人文件”，也不再返回存储路径。

上传、截图和 Connector 图片都走 Relay 的
`/api/bridge-agent/device-files/uploads/{prepare,complete}`；字节仍由设备直传对象存储。

## Bundle 对外协议变更

当前用户于 2026-12-28 确认以下准确范围。Owner 是 Bridge Agent；消费者是调用设备方法的 Agent、
Bundle、平台应用、Hosted Service，以及使用 Connector 图片上传的本地应用。

| 位置 | 之前 | 之后 |
| --- | --- | --- |
| `files.upload` 的 `fileRef` | `{fileId, path, fileName, mimeType, sizeBytes, sha256}` | `{fileReference, fileName, mimeType, sizeBytes, sha256}` |
| `files.download` 参数 | `fileId` 必填 | `fileReference` 与 `fileId` 二选一，都传或都不传报错 |
| 按 `fileReference` 下载的 `fileRef` | 无 | 与 `files.upload` 相同 |
| 按 `fileId` 下载 | 读个人文件 | 参数和结果都不变 |
| `computer.screenshot` | `asset_id`、`object_key` | 新增 `fileReference`，删除 `object_key`，`asset_id` 等于 `fileReference.fileId` |
| `/v1/local-app-assets` | `assetId`、`objectKey` | 新增 `fileReference`，删除 `objectKey`，`assetId` 等于 `fileReference.fileId` |

其余字段不变。文件保留 30 天，单个不超过 256 MiB，每人每工作区合计 10 GiB，由 Relay 执行。

## 按引用下载

客户端不解析 `scope`。Relay 按调用用户的权限解析引用，把短期地址放进设备通道的
`InvokeRequest.resolved_file`；没有解析结果就报错，不改用别的来源。地址和请求头不写入日志、
任务快照或返回值。

## 旧配置

内置文件方法的说明和参数由程序决定。升级后用新合同替换本机配置里保存的旧说明和参数，
保留用户对各方法的启用或停用选择。

## 依赖

`relay` 协议库从 0.53.0（`3b074867`）换到 0.62.0（`a2dee684`），由用户同日确认。
锁文件里没有其他解析变化。

## 发布与恢复

版本由用户同日确认为 0.29.0（MINOR）。原定的 0.28.0 已被另一项改动占用。

需要 Relay 0.62.0。其他用户读取 `fileReference` 需要设备模块 9.2.0（workspace-core 115.1.0），
所以工作区要先升级套件，再更新客户端。没有兼容回退：连接旧 Relay 时上传明确失败。
回退客户端后，新上传重新进入个人文件；已登记的设备文件按 30 天到期清理。

本文不是发布证明，正式发布另行授权。
