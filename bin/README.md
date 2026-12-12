# Retired work

Use the repository root on `v0.10b` for current builds, including the Vector and
Cologne pilot with 0.21 lighting. The files here are outside the build.

* `native-021d.patch` adds a separate 0.21d map target.
* `sdk-level03.patch` exports level 03 for the SDK editor.
* `held-metering.patch` and `room-lighting.patch` record lighting trials.
* `linear-vertex-blend.patch` holds the earlier vertex blend implementation.
* `stripes/` contains the offline texture diagnostics.

Each patch is relative to the commit in [patches.tsv](patches.tsv). To inspect
one from the repository root without changing your checkout, run

```sh
patch=native-021d.patch
base=$(awk -v file="$patch" '$1 == file { print $2 }' bin/patches.tsv)
dir=$(mktemp -d)
git archive "$base" | tar -x -C "$dir"
git -C "$dir" apply "$PWD/bin/$patch"
echo "$dir"
```

[retired.tsv](retired.tsv) maps the remaining historical branch names to
their final commits. The archive merge preserves those commits as parents
without applying their changes to the current source tree. Use
`git show <commit>:<path>` for one file or `git archive <commit>` for a tree.

`bin/local/` is ignored. Keep private recovery data and generated files there.
