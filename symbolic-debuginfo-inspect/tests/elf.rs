mod common;

use common::test_compare_full_parser;

test_compare_full_parser!(crash, "linux/crash");
test_compare_full_parser!(crash_debug, "linux/crash.debug");
test_compare_full_parser!(crash_debug_zlib, "linux/crash.debug-zlib");
test_compare_full_parser!(crash_debug_zstd, "linux/crash.debug-zstd");
test_compare_full_parser!(dynsyms_only, "linux/dynsyms_only");
test_compare_full_parser!(libjemalloc, "linux/libjemalloc.so.debug");
test_compare_full_parser!(cross_language_lto, "linux/cross_language_lto.debug");
test_compare_full_parser!(empty_eh_frame, "linux/arm32/empty-eh-frame/executable");
test_compare_full_parser!(empty_eh_frame_debug, "linux/arm32/empty-eh-frame/debuginfo");
test_compare_full_parser!(cfi_test, "linux/arm64/cfi_test");
test_compare_full_parser!(cfi_pac_ret, "linux/arm64/cfi_pac_ret");
test_compare_full_parser!(variables, "linux/variables/variables");
test_compare_full_parser!(variables_opt, "linux/variables/variables_opt");
test_compare_full_parser!(debuglink, "linux/elf_debuglink/gen/elf_with_debuglink");
test_compare_full_parser!(compressed_gnu, "regression/elf_compressed_gnu");
test_compare_full_parser!(compressed_shf, "regression/elf_compressed_shf");
