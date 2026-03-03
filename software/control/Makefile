.PHONY: setup build clean time-build time-all

ifeq ($(OS),Windows_NT)
	SHELL := pwsh
	SHELLFLAGS := -NoProfile -Command
else
	SHELL := /bin/bash
endif

build:
	cmake -E time cmake --build build

setup:
	cmake -B build -DCMAKE_BUILD_TYPE=Fastest

clean:
ifeq ($(OS),Windows_NT)
	pwsh -File scripts/clean.ps1
else
	./scripts/clean.sh
endif

all: clean setup build