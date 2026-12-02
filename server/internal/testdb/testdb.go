//go:build integration

package testdb

import (
	"crypto/rand"
	"os"
	"strings"
	"testing"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"
)

func Open(t *testing.T) *pgxpool.Pool {
	t.Helper()
	return OpenWithTracer(t, nil)
}

func OpenWithTracer(t *testing.T, tracer pgx.QueryTracer) *pgxpool.Pool {
	t.Helper()
	config, err := pgxpool.ParseConfig(os.Getenv("VANTA_TEST_DATABASE_URL"))
	if err != nil || config.ConnConfig.Database != "vanta_registration_test" {
		t.Fatal("use make test-db to provision the disposable integration database")
	}
	config.ConnConfig.Tracer = tracer
	pool, err := pgxpool.NewWithConfig(t.Context(), config)
	if err != nil {
		t.Fatal("could not open the integration database")
	}
	t.Cleanup(pool.Close)
	return pool
}

func User(t *testing.T, pool *pgxpool.Pool) string {
	t.Helper()
	var id string
	err := pool.QueryRow(t.Context(), `INSERT INTO users (email) VALUES ($1) RETURNING id::text`,
		strings.ToLower(rand.Text())+"@backend-test.example").Scan(&id)
	if err != nil {
		t.Fatal("could not create a test account")
	}
	return id
}
