project('nimbus-build-systems', 'c', 'cpp', meson_version: '>=1.3.0')
relibc = dependency('nimbus-libc', static: true)
libcxx = dependency('nimbus-libcxx', static: true)
headers = include_directories('include dir')
answer = static_library('answer', ['answer.c', 'offset.c'],
  include_directories: headers, c_args: ['-DANSWER_BASE=40'], dependencies: relibc)
executable('build-c', 'main.c', link_with: answer,
  include_directories: headers, dependencies: relibc)
executable('build-cxx', 'main.cpp', link_with: answer,
  include_directories: headers, dependencies: [relibc, libcxx])
