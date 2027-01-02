mod common;

use common::test_compare_full_parser;

test_compare_full_parser!(
    example_framework_dsym,
    "macos/Example.framework.dSYM/Contents/Resources/DWARF/Example"
);
test_compare_full_parser!(crash, "macos/crash");
test_compare_full_parser!(
    crash_dsym,
    "macos/crash.dSYM/Contents/Resources/DWARF/crash"
);
test_compare_full_parser!(
    overlapping_funcs_dsym,
    "macos/overlapping_funcs.dSYM/Contents/Resources/DWARF/overlapping_funcs",
);
test_compare_full_parser!(
    symbolic_1040_dsym,
    "macos/symbolic-1040/symbolic-1040.dSYM/Contents/Resources/DWARF/symbolic-1040",
);
test_compare_full_parser!(
    folded_functions_dsym,
    "macos/folded_functions/folded_functions.dSYM/Contents/Resources/DWARF/folded_functions",
);
