# oriel-notify 的 socket

路径：`$XDG_RUNTIME_DIR/oriel/notify.sock`（`ORIEL_NOTIFY_SOCKET` 或 `--socket` 可以改），权限 0600。报文格式和合成器的 socket 相同：每行一个 JSON，请求写 `{"id": …, "do": "…", …}`，回答 `ok` 或 `err`（含 `code` 和 `message`）。`code` 是 `bad-request`、`not-found`、`failed` 之一。不认识的字段算错误。同一个连接上，一个请求答完才读下一个。

能连上的程序都能读到所有通知，也能替用户关掉通知、点通知上的按钮。

同时最多 16 个连接，多出来的要等。一个连接落后 256 行没读，就会被断开。

## 通知

| 字段 | 是什么 |
|---|---|
| `id` | 编号，从 1 起，服务重启后重新数 |
| `app` | 发通知的程序自称的名字，可能是空的 |
| `icon` | 程序的图标：图标主题里的名字，或者文件的绝对路径；可能是空的 |
| `image` | 通知自带的图片，文件的绝对路径，或者 `null`。程序直接发像素（`image-data`）时，服务把它写成 PNG，放在 socket 旁边的 `notify/` 目录里，通知没了就删掉；被替换时换一个新文件名 |
| `summary` | 标题 |
| `body` | 正文，可能带规范里的标记（`<b>`、`<i>`、`<u>`、`<a href>`、`<img>`），由界面自己解释 |
| `actions` | 按钮，`[{"id": …, "text": …}]`。`id` 为 `default` 的那个不是按钮，是点通知本身做的事，它的 `text` 常是空的 |
| `urgency` | `low`、`normal`、`critical` |
| `timeout` | 弹出后显示多久（毫秒）：`null` 由界面决定，`0` 一直显示到用户处理 |
| `time` | 什么时候来的，自 1970 年起的毫秒数 |
| `desktop-entry` | 发通知的程序的 desktop entry id（不带 `.desktop`），可能是空的 |
| `category` | 规范里的类别，可能是空的 |
| `resident` | 点了按钮之后不消失 |
| `transient` | 不留在通知中心：到时间服务自己把它关掉（原因 `expired`），紧急的除外 |

## 请求

| `do` | 参数 | 回答 |
|---|---|---|
| `hello` | | `service`（`oriel-notify`）、`protocol`（`1`）、`version` |
| `subscribe` | | `null`，随后发 `state` 事件，再发其余事件 |
| `list` | | 和 `state` 事件一样的内容 |
| `dismiss` | `notification`：编号 | `null`。用户关掉了这条，告诉程序原因是 dismissed。没有这条是 `not-found` |
| `dismiss-all` | | `null`。全部关掉 |
| `invoke` | `notification`、`action`：按钮的 `id`，点通知本身是 `default` | `null`。告诉发通知的程序（`ActionInvoked`），再发 `invoked` 事件；不是 `resident` 的随即关掉，原因是 dismissed。没有这条或没有这个按钮是 `not-found` |
| `set` | 可选 `quiet`、`sound`：布尔值 | `null`。改了的写进文件，再发 `settings` 事件；写不了是 `failed`，什么都不改 |
| `notify` | `summary`；可选 `app`（默认 `oriel`）、`icon`、`body`、`urgency`、`actions`（同上）、`replaces`（要替换的编号） | 新通知的编号。桌面自己的通知，和程序从总线上发的一样对待 |

## 事件

| `event` | 字段 |
|---|---|
| `state` | 订阅时发一次：`notifications`（全部，新的在前）、`quiet`、`sound` |
| `notified` | 来了一条，或者一条被替换了：`notification`；`popup`：要不要弹出来；`replaced`：是不是替换已有的那条（编号不变，界面就地更新） |
| `closed` | 一条没了：`id`；`reason`：`expired`（到时间了）、`dismissed`（用户关掉或点了按钮）、`closed`（程序自己收回）、`undefined`（太多了，最旧的被挤掉） |
| `invoked` | 一条的按钮被点了：`id`、`action`。所有连接都会收到；桌面自己发的通知，由发它的界面按编号认出自己的按钮去做事 |
| `settings` | `quiet` 或 `sound` 变了：`quiet`、`sound` |

- `popup` 由服务决定，好让几个界面一致：勿扰（`quiet`）时不弹，替换已有的那条时不再弹。弹出后显示多久、指针停在上面时不消失，是界面自己的事；到时间界面只是不再显示在角落，通知还在。
- 提示音由服务来放（`pw-play`，声音主题里的 `message-new-instant`，紧急的是 `dialog-warning`，通知指定了 `sound-name` 或 `sound-file` 时放它指定的），只放一次，不管有几个界面：要弹出、`sound` 开着、通知没有要求安静（`suppress-sound`）时才放。上一声没放完时不放。

## 例子

```
→ {"id": 1, "do": "subscribe"}
← {"id": 1, "ok": null}
← {"event": "state", "notifications": [], "quiet": false, "sound": true}

（某个程序调用 Notify）
← {"event": "notified", "popup": true, "replaced": false, "notification": {"id": 7, "app": "Firefox", "summary": "下载完成", "actions": [{"id": "default", "text": ""}], …}}

→ {"id": 2, "do": "invoke", "notification": 7, "action": "default"}
← {"id": 2, "ok": null}
← {"event": "invoked", "id": 7, "action": "default"}
← {"event": "closed", "id": 7, "reason": "dismissed"}
```
