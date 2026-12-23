- Rust contract: `autoxide_files::api::Files::public_files` (stable) answers, for up to 200 files at once, the public
  address of each public file and, for an image, its width and height and the address, width and height of every thumbnail
  that exists, narrowest first: enough to write a `srcset`. Two queries at most, whatever the number of files. The width
  and height are kept from now on; for images stored before they are unknown (`None`).
