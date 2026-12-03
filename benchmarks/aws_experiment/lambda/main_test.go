package main

import (
	"testing"
)

func TestHandleMissingEnvReturnsStructuredError(t *testing.T) {
	t.Setenv("CRABCACHE_ADDR", "")
	resp, err := handle(t.Context(), Request{Target: "crabcache", UserID: 1, Mode: "mget"})
	if err != nil {
		t.Fatalf("expected nil Go error, got %v", err)
	}
	if resp.Error == "" {
		t.Fatalf("expected structured error message when CRABCACHE_ADDR is unset")
	}
}
