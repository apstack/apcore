"""Tests for executor system types: ValidationResult import."""

from __future__ import annotations

from apcore.module import ValidationResult


# =============================================================================
# ValidationResult (imported from foundation)
# =============================================================================


class TestValidationResult:
    def test_valid_true_with_empty_errors(self) -> None:
        """ValidationResult(valid=True, errors=[]) stores fields correctly."""
        result = ValidationResult(valid=True, errors=[])
        assert result.valid is True
        assert result.errors == []

    def test_valid_false_captures_errors(self) -> None:
        """ValidationResult(valid=False, errors=[...]) captures error details."""
        result = ValidationResult(
            valid=False,
            errors=[{"field": "name", "code": "missing", "message": "required"}],
        )
        assert result.valid is False
        assert len(result.errors) == 1
        assert result.errors[0]["field"] == "name"

    def test_import_from_apcore_module(self) -> None:
        """ValidationResult is importable from apcore.module."""
        from apcore.module import ValidationResult as VR

        assert VR is not None
