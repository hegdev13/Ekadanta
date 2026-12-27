# Included by whisper.cpp's build, through .cargo/config.toml. On Windows the
# options that make it fast get lost on the way; without them it takes half a
# minute to read one sentence.
if(MSVC)
  add_compile_options(/O2 /Ob2)
  add_compile_definitions(NDEBUG)
endif()
