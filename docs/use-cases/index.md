# Use Cases

* [Subscribe to a source](subscribe-to-a-source.md) - The `T3 Code thread` subscribes to a source with `subscribe`, so that the daemon notifies it about changes of that source.
* [Unsubscribe from a source](unsubscribe-from-a-source.md) - The `T3 Code thread` unsubscribes from a source with `unsubscribe`, so that the daemon stops notifying it about changes of that source.
* [List the current subscriptions](list-the-current-subscriptions.md) - The `T3 Code thread` runs `list` to see its current subscriptions, the sources it is told about.
* [Be notified of a change in a subscribed source](be-notified-of-a-change.md) - The daemon runs `watch-and-notify` and notifies the `T3 Code thread` about a change in a source it is subscribed to.
* [Subscribe to a source and be notified of a change in it](subscribe-and-be-notified.md) - The `T3 Code thread` subscribes to a source with `subscribe`, and the daemon then runs `watch-and-notify` and notifies it about a change in that source.
