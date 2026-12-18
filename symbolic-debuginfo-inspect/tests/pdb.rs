mod common;

use common::test_compare_full_parser;

test_compare_full_parser!(crash, "windows/crash.pdb");
test_compare_full_parser!(crash_with_srcsrv, "windows/crash_with_srcsrv.pdb");
test_compare_full_parser!(crash_with_exception, "windows/CrashWithException.pdb");
