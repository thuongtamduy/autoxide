- `autoxide_files::api::Files`: `open_cleaned` gives a file as it may leave the system (an image without its metadata) and
  `cleaned_size` its size, for modules that send files out. Other implementations of the trait must add both.
