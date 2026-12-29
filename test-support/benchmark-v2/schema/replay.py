"""Check the diagnostic for a malformed questionnaire field."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rust_witness import run

if __name__ == "__main__":
    run(
        "schema",
        "src/tools/native/ask_user.rs",
        "tools::native::ask_user::malformed_questionnaire_field",
    )
