# Results on real sites

24 public sites, opened in the packaged Linux build on 31 December 2026 and
judged by eye about nine seconds after loading. Only the first screen was
checked, signed out. No page crashed the browser.

The test machine's network allowed only some sites. **Google, YouTube, Reddit,
Amazon, Stack Overflow, Hacker News, MDN, BBC and the New York Times were blocked
there and have not been tested.** Expect trouble with the big web apps among
them.

Video did not play at all then. It was tried later, on a Mac: a YouTube page
played and could be moved to another place. Some of its icons were missing.

| Site | Result |
| --- | --- |
| en.wikipedia.org | Good (its image server was blocked on the test network) |
| pypi.org | Good |
| docs.rs | Good; the search icon sits too low |
| crates.io | Good, in light and dark |
| nodejs.org | Good; partner logos are empty boxes |
| servo.org | Good |
| example.com | Good |
| nuget.org | Good; one icon is missing |
| ubuntu.com | Good; the header logo is cramped |
| rubygems.org | Good |
| packagist.org | Good; selects the text in the search box on loading |
| pub.dev | Good; a chart is filled with black |
| yarnpkg.com | Good |
| hex.pm | Good |
| metacpan.org | Good |
| hackage.haskell.org | Good |
| search.nixos.org | Good |
| archive.apache.org | Good |
| cocoapods.org | Good |
| easylist.to | Good |
| gitlab.com | **Broken**: works, but an empty panel covers most of the page |
| github.com | Not conclusive: the server for its styles was blocked, so it showed plain text |
| hub.docker.com | Not conclusive: same |
| bitbucket.org | Not conclusive: usable, but images and some styles were blocked |

jsr.io and npmjs.com showed Cloudflare's "verify you are human" page, which also
needs a server that was blocked. Whether Comet Zero passes that check is unknown.
