-- Material from MLflow, Copyright 2018 Databricks, Inc., licensed under Apache-2.0. See NOTICE.
--
-- What MLflow 3.19.0 (alembic head a8f7c2d654e9) changed in the schema of 3.18.2. Both files
-- together give exactly the schema of a database created by MLflow 3.19.0.

ALTER TABLE endpoints ADD COLUMN exclude_content BOOLEAN DEFAULT '0' NOT NULL;

CREATE TABLE scorer_tags (
	scorer_id VARCHAR(36) NOT NULL, 
	"key" VARCHAR(250) NOT NULL, 
	value TEXT NOT NULL, 
	CONSTRAINT scorer_tag_pk PRIMARY KEY (scorer_id, "key"), 
	CONSTRAINT fk_scorer_tags_scorer_id FOREIGN KEY(scorer_id) REFERENCES scorers (scorer_id) ON DELETE CASCADE
);
