ALTER TABLE user_idp_bindings
    ADD CONSTRAINT uq_user_idp_bindings_idp_subject UNIQUE (idp_id, idp_sub);
