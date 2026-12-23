# lshn

**A terminal Hacker News reader built for speed: scan the stories, and read each one — the article and its comments — without leaving the list.**

`lshn` shows HN's front page on the left and the selected story on the right: its title, the article it links to (pulled out of the page the way a browser's reader mode does), and then its comments, threaded. Holding `↓` shows each story as fast as your keyboard repeats, because the stories around the one you're on are fetched before you get to them.

![lshn: the front page on the left, and the selected story on the right: its title drawn big, the article's picture, and its text](docs/screenshot.png)

## Install

With [Homebrew](https://brew.sh), on macOS and Linux:

```sh
brew install sanford/tap/lshn
```

On Windows, with [Scoop](https://scoop.sh):

```powershell
scoop bucket add sanford https://github.com/sanford/scoop-bucket
scoop install sanford/lshn
```

Or download `lshn-windows-x64.zip` from the [latest release](https://github.com/sanford/lshn/releases/latest), unzip it, and put `lshn.exe` in a folder on your `PATH`. It needs nothing else installed. Or, from PowerShell:

```powershell
$dir = "$env:LOCALAPPDATA\Programs\lshn"
Invoke-WebRequest https://github.com/sanford/lshn/releases/latest/download/lshn-windows-x64.zip -OutFile "$env:TEMP\lshn.zip"
Expand-Archive "$env:TEMP\lshn.zip" $dir -Force
[Environment]::SetEnvironmentVariable('Path', "$([Environment]::GetEnvironmentVariable('Path', 'User'));$dir", 'User')
```

Then open a new terminal and run `lshn`. Windows Terminal draws articles' pictures.

With Cargo, if you have a [Rust toolchain](https://rustup.rs), from [crates.io](https://crates.io/crates/lshn):

```sh
cargo install lshn
```

Or build from source:

```sh
git clone https://github.com/sanford/lshn
cd lshn
cargo build --release
./target/release/lshn
```

While hacking on it, `./run.sh [ARGS]` (or `.\run.ps1 [ARGS]` on Windows) formats the code, builds, installs to `~/.local/bin`, and runs in one step.

## Usage

```sh
lshn                 # the front page
lshn best            # ...or new, best, ask, show, jobs, saved
lshn 12345           # open a story or comment: its id, or its link on HN
lshn example.com/a   # or read any page, as a story's article is read
lshn 12345 | less -R # not a terminal: print a story, its article and comments
lshn | head          # not a terminal: list the front page (points, comments, title, link)
```

`-w 100` caps the text width. `-p` prints without colors, as does setting `NO_COLOR`. `--theme NAME` picks a color theme, and `--no-mouse` leaves the mouse to the terminal, so its own text selection works.

### Keeping a story or page as Markdown

`--markdown` prints a story, its article and its comments as Markdown to keep, with the date each was posted rather than how long ago. Any other page comes out the same way, so it turns a link into a Markdown file:

```sh
lshn 12345 --markdown > story.md
lshn https://example.com/post --markdown > post.md
```

A page is its title, a link to it, and its article, read as a story's is: its text without the site's menus and footers, its links whole, its formulas as text, and its pictures as links to them. An arXiv paper is the whole paper. A page lshn can't read (a PDF, or one drawn by JavaScript) says so instead.

### Keys

In the list:

| Key | |
|---|---|
| `↑` `↓` `j` `k` | Move; with `Shift` (`⇧↑` `⇧↓` `K` `J`), a page at a time |
| `g` `G` | The first story, the last |
| `Enter` | Read the story full screen |
| `→` `l` | Go to the story, as `Tab` does: beside the list, if there's room |
| `Tab` | Go to the story. On a terminal 80 columns or wider the list stays beside it, and `Tab` goes back and forth between them |
| `C` | Jump the preview to the comments, and back |
| `Space` `b` | Page through the preview |
| `/` | Filter the list by title; `Esc` clears it |
| `1`–`7` | Top, New, Best, Ask, Show, Jobs; and Saved, the stories you've saved, the latest first |
| `s` | Search all of HN's stories: the matches, best first, become the list. While typing, `Tab` puts the newest first instead, and `⇧Tab` goes only so far back: the past day, week, month or year. A link or an item's id opens it instead |
| `S` | Save the story to read later (★ in the lists), or no longer |
| `m` | Mark the story read, or unread again |
| `x` | Hide the story from the lists, for good (90 days, anyway); `X` shows the hidden ones, crossed out, and `x` brings one back |
| `O` | Keep the outline beside the preview, or not |
| `q` `Esc` | Quit |

Reading:

| Key | |
|---|---|
| `↑` `↓` `j` `k` | Scroll two lines (`scroll` in the settings); in the comments, go comment to comment, stopping on each link in one. `J` `K`, a page |
| `Space` `b`, `d` `u`, `g` `G` | Page, half page; top, bottom. On a comment, `Space` folds it |
| `F` `E` | Fold every thread to a line; unfold everything |
| `C` | To the comments, and back to where you were |
| `]` `[` | Next and previous comment, replies included (or heading, in the article) |
| `}` `{` | Next and previous thread: top-level comments only |
| `o` | The outline: the article's headings and each top-level comment. The story follows as you move through it; `/` filters it, `Enter` goes there |
| `O` | Keep the outline open beside the story |
| `/` `n` `N` | Search the story; next and previous match |
| `f` | Follow a link: type the letters drawn on it |
| `Enter` | On a highlighted link, follow it. Otherwise: beside the list, the story full screen; full screen, back to the list, where you were, with the story beside it |
| `Esc` `←` `h` `Backspace` | Back to where you followed a link from, then to the list. `←` never quits, however many times you press it |
| `Ctrl-J` `Ctrl-K` (or `Ctrl-↓` `Ctrl-↑`, `⇧↓` `⇧↑`, `>` `<`) | Next and previous story: what `↓` and `↑` do in the list |
| `\` | Keep the list on screen while reading |

Anywhere:

| Key | |
|---|---|
| `w` `W` | Open the story's link, or its HN page, in the browser. On a highlighted link, `w` opens that |
| `c` | Copy: a menu saying just what each choice copies — the story's link, its HN page, a Markdown link to it, the comment being read or a link to it, or the article. `v` there selects lines from the keyboard: `j` `k` for more or less, then `c` |
| `v` | Upvote: in the list, the selected story; reading, the comment being read, or above the comments, the story. Again takes the vote back |
| `r` | Reply to the same, in a box over the bottom of the screen |
| `i` | Replies to you (see below) |
| `L` | Log in to HN, or out |
| `R` | Reload |
| `t` | Pick a color theme |
| `?` | All of the above |
| `Q` `Ctrl-C` | Quit, from anywhere |
| `Ctrl-Z` | Suspend, as in the shell: `fg` comes back |

`Home` `End` `PgUp` `PgDn` do what they say. Emacs keys work too: `Ctrl-N` `Ctrl-P`, `Ctrl-V` `Alt-V`, `Alt-<` `Alt->`, `Ctrl-G`, and `Ctrl-S` `Ctrl-R` to search.

So does the mouse: the wheel scrolls whatever's under it, a click selects a story (and a second click reads it), reads the story shown beside the list, follows a link, jumps through the scrollbar, or goes to a place in the outline. In the header, clicking `lshn` goes back to the list, on the first tab (Top), clicking a tab (`2 New`, `s Search`, …) does what its key does, and after following a link, clicking `esc Back` goes back a page. Dragging over the text copies it when you let go, scrolling on while you hold it past the top or bottom; double-click copies a word, and triple-click a whole paragraph. It's copied as plain text: without the bars beside comments, paragraphs whole however they're wrapped, and links that show an address, often cut short, as the whole address.

### Following links

Every author's name is a link: follow it (`f`, or click) for their page — karma, when they joined, what they say about themselves, and what they've posted lately, with `]` `[` going from post to post. Links to stories on HN open here too, rather than in the browser, and a story's own "comments" link goes to its comments; a link to a comment opens its story there, with the comment selected. Other links are read here too, the way a story's article is: the page's text, its pictures, its headings in the outline, and its own links to follow on. `Esc` (or clicking `esc Back` in the header) goes back the way you came, each page where you left it. `w` opens the page in the browser instead, as it does videos and posts on X, which have nothing to read here; `c` copies its address, or the article.

Reading the article, the link you're reading by is highlighted, ready for `Enter` (or `w`, or `c`). It's the one nearest a band a third of the way down the screen, which starts at the top of the screen and ends at the bottom, so even the first and last links get their turn. `↓` and `↑` scroll as usual, but where links come close together, side by side on a line or a line after another, they go link to link first, so none is skipped. `f` or a click still gets any link at once.

### Voting and replying

`v` and `r` act as you on HN, so the first time, `L` (or `v` or `r` themselves) asks you to log in. lshn keeps HN's session, never your password: in the system's keyring (Keychain on macOS, Credential Manager on Windows, the Secret Service on Linux) or, where there isn't one, in `~/.lshn/session`, encrypted with a passphrase you choose, and asked for once a run.

In the comments, `j` and `k` (or `↓` `↑`) go from comment to comment, and the page only scrolls as far as it takes to show the next one whole; one taller than the screen is read down a line at a time first. The selected comment has a band behind it and its bars in the accent color, with `r reply · v upvote · space fold` beside its author, and the footer says who `r` would answer. `Space` folds it and its replies to one line (`▸ 12 more`) and back; `F` folds every thread, `E` unfolds everything. In a comment with links in it, `↓` and `↑` go link to link instead: coming to the comment highlights its first link (or from below, its last), the footer shows where it goes, `w` opens it (`c` copies it), and `Esc` lets go of it. Links you've opened are dimmed. `]` and `[` also go comment to comment, links or not, and `}` and `{` thread to thread. `v` and `r` act on the selected comment, or above the comments, on the story. A reply is written in a box over the bottom of the screen, with what you're answering still in view above it: the text wraps as you type, `Enter` starts a new line, and pasting works. `Tab` goes to its **Cancel** and **Post** buttons, and back (or click them); `Ctrl-S` posts from anywhere, and `Esc` cancels. Cancelling keeps what you wrote: `r` on the same comment carries on with it. For a long reply, `Ctrl-O` opens it in `$VISUAL` or `$EDITOR`, with what you're replying to quoted below a line, and brings it back to the box. Drafts stay in `~/.lshn/drafts/` until they're posted, so nothing is lost if HN says no. When it does — you're posting too fast, say — lshn tells you what it said, and never tries again by itself.

![Reading a story's comments full screen: threads in bars, and the selected comment on a band, with r reply · v upvote · space fold beside its author](docs/comments.png)

### Replies to you

`i` shows the replies to your latest 30 comments and stories, newest first, each with what it answers. The header says when there are new ones (`i 3 new replies`), checked when lshn starts; they're marked `new` on the page, and aren't new any more once you've seen it. As in a thread, `j` and `k` go from one to the next, and `r` and `v` reply to the one selected or upvote it; its age is a link to it in its story.

lshn knows who you are once you've logged in (it keeps your username, which is public on HN, in `~/.lshn/user`), or from `user = "you"` in the settings, for seeing your replies without logging in.

### What it remembers

Stories you've opened fade in the list, and when they've had comments since, say how many: `+12`. Open one again and its new comments are marked `new`, and the comments' heading counts them. They stay marked while you read, and aren't new any more once you move on.

What it fetches is kept in `~/.lshn/cache/` for a week, so the last lists, stories and comments show the moment it starts, and are replaced as fresh ones arrive, without losing your place. Without a connection, what's saved is still there to read. Articles are fetched once. What you've read is in `~/.lshn/seen.json`, for 90 days: deleting it forgets it all, and `m` in the list forgets one story. Stories you've saved are in `~/.lshn/saved.json`, and those you've hidden in `~/.lshn/hidden.json`, for 90 days.

### Where it comes from

Story lists and stories come from HN's [official API](https://github.com/HackerNews/API). Each story's comments come from [Algolia's HN API](https://hn.algolia.com/api) in one request, however many there are, with the top-level comments put in HN's order. Articles are fetched from their sites and reduced to their text with [dom_smoothie](https://github.com/niklak/dom_smoothie), a port of Firefox's Readability. Pages that are really apps, videos or PDFs say so, with the address and `w` to open the website in the browser or `c` to copy it. So do pages that show their text with JavaScript, which lshn doesn't run; and a page with no article to read shows what it says about itself instead, its picture and description.

Markdown pages (a README on GitHub's raw site, say) are read as Markdown, and plain text (an RFC) as it's laid out, with its paragraphs flowing to fit. A link to a paper on arXiv opens the paper itself, from the HTML arXiv makes of most of them, rather than its abstract or a PDF. Formulas, whether a page has them in MathML (arXiv's, Wikipedia's) or in TeX for MathJax or KaTeX to draw, are written out in Unicode: `x² + y² = z²`, `∑ᵢ aᵢ`, `√(dₖ)`. And what some sites put among an article's paragraphs that isn't the article, such as a photo's credit, "Listen to this story", or Wikipedia's references, is left out.

Comments follow HN's convention for quoting: a paragraph starting with `>` is shown in italics, so a reply reads as what it answers and then the answer. The story's author is marked `(OP)`, and HN's moderators `(mod)`. Code is colored by its language, and code that doesn't say what language it's in (most in comments) is colored when there's no mistaking it.

In the list, a title's `Show HN:`, `Ask HN:` and the like stand out, as does a YC batch, `(YC W24)`; a year, `(1987)`, and what a link is, `[pdf]`, are quieter. The terminal's title says what's on screen, and terminals that show progress in their tabs (Windows Terminal, Ghostty, iTerm2 3.6) show when something's loading.

An article's pictures are shown with it: the first at the top, the rest after the paragraphs they're in (the preview shows only the first). Terminals that can draw pictures (iTerm2, Kitty, WezTerm, Ghostty, and those with Sixel) show the picture itself; others, and tmux, get a rougher version drawn in colored half blocks. `images = false` turns them off.

In terminals that can draw text bigger (Kitty), each story's title is drawn at twice the size. `big-titles = false` turns that off.

Everything a story or comment says is treated as text: none of it can become formatting, or reach the terminal as a control sequence.

### Settings

`~/.lshn/config.toml`, all optional:

```toml
theme = "tokyo-night"   # hn (the default: HN's orange), amber, green, auto, dark, light, or one of Omarchy's themes
width = 100             # wrap text at 100 columns
feed = "best"           # the list to start with
mouse = false           # leave the mouse to the terminal
outline = true          # show the outline beside stories
scroll = 1              # lines j and k scroll (default 2)
images = false          # don't show articles' pictures
mute = ["example.com", "crypto"]  # hide stories from these sites (and their subdomains),
                                  # or with these words or phrases in their titles
big-titles = false      # titles at the text's size, even in Kitty
user = "you"            # whose replies i shows, without logging in
```

`lshn --edit-config` opens it in your editor, starting one with every setting listed, and says if what you saved can't be read. `--config FILE` reads another file instead.

`amber` and `green` are `hn` in an old terminal's amber and green, and like it, keep your terminal's background. Here's amber, with the copy menu open over the comments:

![lshn in the amber theme, with the copy menu open: the story's link, its HN page, a Markdown link, the comment, the comment's link, the article, or a selection](docs/amber.png)

Themes of your own go in `~/.lshn/themes/`, as `NAME.toml` or `NAME/colors.toml` in [Omarchy's](https://omarchy.org) `colors.toml` format, and are listed with the others.

`lshn --completions zsh` (or bash, fish, elvish, powershell) prints a script that completes lshn's options, and `lshn --man` its man page.

## License

Copyright (C) 2026 Sanford Lincoln

`lshn` is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version. See [LICENSE](LICENSE).

The color themes in [`themes/`](themes/) are [Omarchy](https://omarchy.org)'s, copyright (c) David Heinemeier Hansson, and used under the MIT License (see [themes/LICENSE](themes/LICENSE)), except lshn's own `hn`, `amber` and `green`.
