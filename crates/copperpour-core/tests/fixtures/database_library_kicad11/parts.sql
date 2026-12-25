CREATE TABLE "TestPoints" (PartID TEXT PRIMARY KEY, Symbol TEXT, Footprint TEXT, Val TEXT, Descr TEXT, MPN TEXT, Diameter REAL, Rating NUMERIC, Words TEXT, Filters TEXT, NoBom INTEGER, "Off Board" TEXT, NoSim TEXT);
INSERT INTO "TestPoints" VALUES ('TP-001', 'Base:TestPoint', 'TestPoint:TestPoint_Pad_D1.0mm;TestPoint:TestPoint_Pad_D1.5mm', 'KS5015', 'Round test pad', 'KS-5015', 1, 62.5, 'probe pad', 'Pin* Test*Pad*', 0, 'maybe', NULL);
INSERT INTO "TestPoints" VALUES ('TP:002', 'Base:TestPoint', 'TestPoint:TestPoint_Pad_D1.0mm', 'KS5000', 'Small test pad', NULL, 0.5, 100, NULL, 'Test*', 1, 'Yes', 'y');
CREATE TABLE "voltage regulators" (Id INTEGER PRIMARY KEY, Sym TEXT, Fp TEXT, Mpn TEXT, Sheet TEXT, Words TEXT, Filters TEXT, "Off Board" TEXT);
INSERT INTO "voltage regulators" VALUES (33, 'Base:LD1086DT33TR', '', 'LD1086DT33TR-X', 'https://example.com/ld1086.pdf', NULL, 'TO?252*', 'Yes');
CREATE TABLE "OpAmps" (Part TEXT PRIMARY KEY, Sym TEXT, Fp TEXT, Mpn TEXT, Filters TEXT);
INSERT INTO "OpAmps" VALUES ('TSV991', 'Base:TSV991AILT', 'Package_TO_SOT_SMD:SOT-23-5', 'TSV991AILT', 'SOT?23*');
