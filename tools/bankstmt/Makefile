.PHONY: check guard fmt test

check: guard
	uv run ruff check
	uv run ruff format --check
	uv run mypy --strict src
	uv run pytest

guard:
	python3 scripts/privacy_guard.py --all

fmt:
	uv run ruff format
	uv run ruff check --fix

test:
	uv run pytest
