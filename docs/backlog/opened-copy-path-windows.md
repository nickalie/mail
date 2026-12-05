---
worth: no
where: src/browser.rs (open_system_file for Windows)
added: 2026-12-05
---
# On Windows, two rare paths of an opened attachment can fail

The launcher gets the real path of the copy, without the `\\?\` prefix. Two rare cases can fail:

- In the Store build, the real path is longer. A file name of more than about 140 characters can go over the path
  limit of Windows. The path before the conversion does not help, because other apps do not find the file there.
- If the cache is on a network share, the `url` crate changes a server name that is not ASCII to punycode.

Download still works. Nobody saw these cases on Windows. They come from a review of the code.
