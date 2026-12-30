# kvtool

A small tool for the stores of `pkg/kv`.

```sh
mizan build examples/kvtool --release -o kvtool
./kvtool app.db put greeting hello           # makes the store
./kvtool -b users/admins app.db put ann yes  # in a nested bucket
./kvtool app.db list                         # a nested bucket ends in `/`
./kvtool -b users/admins app.db get ann
./kvtool app.db delete greeting
./kvtool app.db check
./kvtool app.db stats
./kvtool app.db compact small.db
```

`get`, `list`, `check`, `stats` and `compact` open the store to read only. Keys and values are
taken as text, and bytes that are not UTF-8 are shown as U+FFFD. Exit status: 0; 1 when the key
is not there or `check` finds damage; 2 on an error.
