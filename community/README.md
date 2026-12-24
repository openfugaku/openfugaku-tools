# Community pages

Each folder here is one person's page at `fujimod.com/community/@<GitHub username>`.

To add or change yours, open a pull request that changes only
`community/<your GitHub username>/`. It lands by itself within a few minutes when
the check passes. Nobody has to approve it, and a pull request from a fork works
the same way. The site follows within about ten minutes.

| File           | Contents                                                  |
| -------------- | --------------------------------------------------------- |
| `profile.toml` | The details at the top of the page. Required.             |
| `page.md`      | A longer Markdown page, at most 32 KB. HTML is not shown. |
| `images/`      | Up to 20 PNG, JPEG or WebP images, at most 1 MB each.     |

`profile.toml`, where every field is optional:

```toml
intro = "I shoot street with an X70 and work on focus tools."
testers = "Anyone with an X-E2 and a manual focus lens."
cameras = ["X70", "X-E2"]
filament = "Mina"
discord = "mina.example"
website = "https://example.com"
pinned = "focus-peaking-colors"
```

`pinned` is the branch shown first. In `page.md`, show an image with
`![Focus peaking in yellow](images/yellow.jpg)`; images from other sites are not
shown.

If the check fails, open its **Details** to see what to change, then push again.
To remove your page, delete the folder.
