package io.github.rennerdo30.pyrite.fabric;

/** Duck interface added to client chunk sections: which mirrored section they are. */
public interface SectionTag {
	long NONE = Long.MIN_VALUE;

	long pyrite$key();

	void pyrite$setKey(long key);
}
